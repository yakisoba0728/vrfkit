# Rust API and bindings

Depend on the `vrfkit` facade for application code. Pick the least detailed
output that answers the question. A **completed match** reconciles evidence
across time. An **event stream** delivers observations immediately. A
**record visitor** exposes the wire evidence needed to audit a result.
See [gameplay histories](HISTORIES.md) for specialized Rust readers
and [language bindings](BINDINGS.md) for other runtimes.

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
| `default-features = false` | Container, records, reader and gameplay. The engine enables portable Oodle decoding. | Native `scan`, `inspect`, `validate`, `diag`, `gameplay`, `timeline` |
| `vrfview` | Add viewer projection and plain JSON. | Core commands |
| `vrfview-gzip` | Also enable reproducible gzip using the Rust flate2 backend. | Core commands |
| `vrfview-browser` | Viewer plus bounded browser traversal and projection. Select alone for bare Wasm. | Core commands on native targets |
| `export` (default) | Include `vrfview-gzip` and native Arrow, Parquet and Zstandard export. | Native core plus `vrfview` and `export` |

Cargo features combine. Disable defaults to avoid selecting export when
requesting just one viewer feature. Only `export` enables the two extra
CLI commands. Native paths, prefetch, transactions and the CLI require a
non-Wasm target. The dedicated worker uses
`wasm32-unknown-unknown` with no WASI, files, native threads, gzip or
columnar writer. For the framing-only container crate, disabling its own
default `oodle` feature is a separate choice.

`vrfkit::SUPPORTED_BRANCHES` lists the 35 registered, case-sensitive
branch strings. Use `vrfkit::BuildId::known_branch` to retain the exact
regional name. `BuildId::for_branch` selects one of the 29 measured
[catalog columns](PATCH_ONBOARDING.md#build-and-scope). An unknown name
returns `None`. The [scan command](USAGE.md#scan) inventories a directory
before you commit to decoding individual files.

## Read a match

```rust
use vrfkit::gameplay::{self, MatchError, MatchSummary};
use vrfkit::{Decoded, ReadError};

fn load_match(path: &str) -> Result<Decoded<MatchSummary>, ReadError<MatchError>> {
    gameplay::read_path(path)
}

fn gameplay_json(path: &str) -> Result<String, Box<dyn std::error::Error>> {
    let decoded = load_match(path)?;
    Ok(decoded.value.to_json(&decoded.summary)?)
}
```

Use `gameplay::read(&bytes)` for an in-memory slice. Both entry points
return `Result<Decoded<MatchSummary>, ReadError<MatchError>>`. The `value`
is the gameplay projection. The `summary` describes the traversal. Both
can contain private data. Keep the pair together for `to_json` or
`decoded.value.write_json(&decoded.summary, &mut writer)`. Both formatters
produce the redacted gameplay v1 document with one final LF and require
tracked rewards from the same read.

The match projection uses the main stream, tracked rewards, round results
and movement counts. Use it for the final roster, played rounds versus
unplayed awards, spike custody, corroborated deaths and late credit.
By default spike custody requires one physical spike open. To fold matching
spike and proxy wakes after dormancy, use
`gameplay::Options::default().with_custody_wakes(true)` and call its
`read` or `read_path`. A successful read may still contain ambiguous
references, unknown signals and missing evidence. Consult coverage and
loss counts before presenting rates. For a stable public JSON shape, use
[gameplay v1](USAGE.md#gameplay) or `gameplay_json` in the
[Python SDK](BINDINGS.md#python-sdk).

### Skirmish

For global 13.11 Skirmish, use the same `gameplay::read` or
`gameplay::read_path` call. Round phases and resets must belong to one
game state. The reader checks the live round-result declarations and
verifies the losing team when elimination evidence is present. It rejects
mixed mode evidence and missing required resets. Player-state references
link the roster, combat reports and kills. Use `gameplay::scores` for
spawn and respawn evidence tied to the current player. Keep distinct
lives separate when comparing damage and deaths.

## Subscribe to gameplay

```rust
use vrfkit::gameplay::GameplayEvent;

fn run() -> Result<(), vrfkit::ReadError<()>> {
    let path = "match.vrf";
    let mut sink = |e: GameplayEvent| { println!("{} ms", e.time_ms); Ok::<_, ()>(()) };
    vrfkit::gameplay::stream_path(path, &mut sink)?;
    Ok(())
}

fn main() -> Result<(), &'static str> {
    run().map_err(|_| "Discard provisional observations")
}
```

`gameplay::stream(&bytes, &mut sink)` and native
`gameplay::stream_path(path, &mut sink)` return
`Result<gameplay::EventCounts, vrfkit::ReadError<S::Error>>` for
`S: gameplay::GameplayEventSink + ?Sized`. A closure implementing
`FnMut(GameplayEvent) -> Result<(), E>` qualifies. For a stateful
subscriber, implement the trait directly. This sink counts events and
rejects the first observation beyond its budget.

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

Events are owned, redacted and main-stream only. `ordinal: u64` starts at
zero and preserves delivery order. `time_ms: u32` is replay time in
milliseconds. `kind: gameplay::GameplayKind` identifies the observation.
Include a wildcard arm when matching this non-exhaustive enum.

| Observation | Interpretation |
| --- | --- |
| `RoundStarted`, `SwitchTeams`, `RoundPhaseObserved` | A native marker or phase write. Preserve repeats and clock regressions. |
| `CharacterDeath`, `CharacterUltimateUsed` | An observed event with replay-local references. A late correction can change final attribution. |
| `SpikePlanted`, `SpikeDefused`, `SpikeExploded` | Objective signals. Resolve custody and round membership with the completed match. |

The stream never reads checkpoints, generates identities or sorts by time.
Unknown native groups increment `unknown_events` without a callback.
Unknown phase bytes still emit an event and increment `unknown_phases`.
Keep unresolved references explicit. The first sink rejection stops
delivery and returns `ReadError::Consumer(error)`. A later decode failure
can invalidate earlier observations. Stage derived results until the call
returns `Ok`. A callback that pushes every event into a vector takes memory
proportional to the match.

### Opt-in gameplay histories

The [history guide](HISTORIES.md#opt-in-gameplay-histories) lists
28 [individual readers](HISTORIES.md#independent-readers). Use
[`FullTimeline`](HISTORIES.md#fulltimeline) to correlate selected
categories in one traversal.

### World doors

See [world doors](HISTORIES.md#world-doors) for the opt-in 13.11
projection, supported maps and property and function checks.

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
- `read_metadata(&bytes)` returns a `Preamble` even for an unmeasured branch
  with a valid header. `read(&bytes, &mut visitor)` traverses the replay.
  `read_seek(reader, &mut visitor)` rewinds a stable `Read + Seek` source.
  Native `read_path(path, &mut visitor)` opens a local file.
  `read_bounded(reader, vrfkit::ByteLimit::new(n), &mut visitor)`
  buffers a nonseekable source up to the encoded byte limit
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
  `project`, `project_seek`, `project_bounded` and native `project_path`
  consume the sink in place of the visitor, call `finish` once after a
  successful traversal and return `Result<Decoded<S::Output>, ReadError<S::Error>>`.
  On failure discard all provisional work.
- A builder's `requirements()` describes the `ReadOptions` it needs.
  Combine requested routes with `Routes::union` and retain the most
  detailed movement and checkpoint policies the consumers need. Check
  each builder's finish result before publishing any combined projection.

### Options, errors and units

| Read option | Default and effect |
| --- | --- |
| `with_checkpoints` | `CheckpointMode::Skip`. `Include` enables independent snapshots in file order. |
| `with_movement` | `MovementMode::Rows`. `Counts` retains totals without rows. `RowsWithWire` adds wire evidence. |
| `with_routes` | `Routes::NONE`. A disabled capture differs from an enabled one with no matches. |
| `with_schema_limits` | `SchemaLimits::default()` permits 4,096 groups, 1,048,576 field slots, 256 lookup rebuilds, 1,000,000 GUIDs and 128 MiB of retained strings per registry. |
| `with_serial` | Native only, default `false`. Pass `true` to disable ReplayData read-ahead. |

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

`vrfkit::CheckpointReader::open(path)` indexes up to 1,048,576 native
file locations. Use `open_with_limit(path, limit)` for a custom count.
`checkpoints()` preserves original ordinals. `at_or_before(time_ms)`
chooses the latest header start at or before the query, breaking ties
toward the later ordinal. `at_or_after(time_ms)` chooses the earliest
eligible start and earlier ordinal. `in_window(range)` preserves file order
and the requested inclusive or exclusive bounds.

Pass the location's zero-based `checkpoint_index` to the mutable reader.
The explicit read ignores the sequential `CheckpointMode::Skip` default.

```rust
use vrfkit::{CheckpointEvent, CheckpointReader, CheckpointSummary, ReadError, ReadOptions};

fn snapshot(path: &str, time_ms: u32) -> Result<Option<CheckpointSummary>, ReadError<()>> {
    let mut index = CheckpointReader::open(path)?;
    let Some(location) = index.at_or_before(time_ms) else {
        return Ok(None);
    };
    let visit = |_: CheckpointEvent<'_>| Ok::<_, ()>(());
    index.read(location.checkpoint_index, ReadOptions::default(), visit).map(Some)
}
```

Retry or select another checkpoint after an error. Header start time and
decoded frame time can differ. Indexed field offsets start locally at
zero. Streamed checkpoint offsets advance cumulatively. Keep
the original checkpoint ordinal in either case. Each snapshot starts a
new registry, channel state and declarations. Preserve empty blocks and
final partials. Never join actor identities across these streams.

### Interval seeking

Use `vrfkit::seek` from the facade. The same API is available through
`vrf_engine::seek` when using the `vrf-engine` crate directly.
`index_checkpoints` and `index_checkpoints_path` read checkpoint and
ReplayData bounds without inflating the archive. Supply an inclusive
`TimeInterval { start_ms, end_ms }` and a mutable visitor to
`read_interval(bytes, interval, visitor)` or
`read_interval_path(path, interval, visitor)`.

The reader seeds replication from the latest eligible snapshot before the
first overlapping chunk. With no eligible snapshot it starts at packet
zero. The visitor receives metadata and in-range packet batches and
container events. Snapshot rows stay internal. Packet and bunch ordinals
are local to this read. Use replay clock bounds for a round, since a
checkpoint ordinal need not match a round number. Missing intermediate
snapshots can omit prior updates. Use `ReplayReader` for complete history
or globally comparable ordinals.

## Viewer and export

Add `features = ["vrfview"]` to the dependency for JSON, or
`features = ["vrfview-gzip"]` for JSON and native gzip. Select the sample
rate before decoding.

```rust
use vrfkit::vrfview::{self, Options, SampleRate};

fn render(path: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let rate = SampleRate::try_from(12_u16)?;
    let options = Options::default().with_sample_rate(rate);
    let decoded = vrfview::read_path(path, options)?;
    let mut json = Vec::new();
    decoded.value.write_json(&mut json)?;
    json.push(b'\n'); // Match the plain CLI output.
    Ok(json)
}
```

`vrfview::read(&bytes, options)` and native `vrfview::read_path(path, options)`
return `Result<Decoded<Bundle>, ReadError<ViewError>>`. The default is 12 Hz.
`Options::default().with_sample_hz(hz)` also validates a `u16` and
returns `Result<Options, ViewError>`. Use 1–1000 Hz for sampling or
`SampleRate::ALL` (0) for all distinct timestamps. A rate of 1001 is
invalid. The last valid correction wins at
a duplicate millisecond. Sampling preserves forced points around resets,
life changes and round transitions.

| Viewer output | Bytes on success |
| --- | --- |
| Rust `Bundle::write_json(&mut writer)`, plain C, browser | Compact UTF-8 JSON ending in `}` |
| Plain CLI and Python SDK | The same document followed by one LF |
| Rust `Bundle::write_gzip(&mut writer)`, gzip CLI, Python and C | One gzip member containing the document **and** LF, level 5, mtime 0, OS 255, no filename |

Both Rust writers accept a mutable `Write`, including a trait object.
`write_json` returns `serde_json::Result<()>` and leaves flushing to the
caller. Native `write_gzip` returns `std::io::Result<()>` including the final
flush. Check both serialization and I/O errors.

### Analytics export

With the native `export` feature, call
`vrfkit::analytics_export::read_path(path, rate)` or `read(bytes, rate)`
once. Use `SampleRate::try_from(12)` for a 12 Hz projection. Reuse the
result for each output. `Projection::write_tables(dir, Format::Parquet, true)`
or `Format::Csv` creates eight files in an existing staging directory.
The table names are `players`, `rounds`, `kills`, `damage`, `shots`,
`economy`, `spike_events` and `ticks`. Existing files are refused.
Discard the staging directory on failure.

For `ndjson-v10` call `projection.write_ndjson(writer, true)`. For direct
row processing use `projection.stream(&mut sink, true)` with a
`vrf_export::analytics::Sink`. The final boolean requests redaction of
the extra player-state join key. Join on local player numbers. Times are
replay milliseconds, positions are centimeters, angles are degrees and
rounds are one-based. Keep absent round assignments null. Use the
[raw export](USAGE.md#export) for payload bits or checkpoint rows.

### Native publication and CLI dispatch

With `export` enabled, use `vrfkit::export` for the Arrow schemas and
Parquet writers. For a complete [directory export](USAGE.md#export), call
`vrfkit::native::publish(request)` with a `vrfkit::ExportRequest<'_>`.
It returns `Result<vrfkit::ExportReceipt, vrfkit::CommandError>`.
For example, `vrfkit::ExportRequest::new("match.vrf", "tables").with_checkpoints(true)`
requests all thirteen tables. The default is main only with parallel work,
no progress messages and no cancellation file. Use `with_low_resource(true)`
for serial work, `with_progress(true)` for stderr reports and
`with_cancel_file(Some(path))` with a borrowed `&std::path::Path` to
request cancellation if the file appears. The export module re-exports
`publish`, `ExportRequest` and `ExportReceipt`.

Use a stable input and a private parent directory. Check
`receipt.verdict` and `receipt.manifest_path()` after success. If the final
rename fails, the publisher attempts to restore the prior output. Retain
any recoverable copies named in the error and keep those paths private.

For embedded CLI dispatch, `vrfkit::cli::run(args, stdout, stderr)` takes
`&[String]` **including argv[0]** and two `&mut dyn std::io::Write` arguments.
It returns `Result<std::process::ExitCode, vrfkit::CommandError>`.
`vrfkit::run_cli(args)` takes the same `&[String]` and uses the process
streams. It returns `Result<u8, vrfkit::CommandError>`. Either function can
return `Ok` with a nonzero [validation status](USAGE.md#exit-codes).

## Python SDK

Use the [native Python SDK](BINDINGS.md#python-sdk) for in-process
gameplay, validation, event callbacks and viewer conversion.

### SDK signatures

See the [Python signatures and return types](BINDINGS.md#sdk-signatures)
for input limits, defaults, callbacks and exceptions.

### DataFrames

See [DataFrames](BINDINGS.md#dataframes) for tick and event selection,
cached match tables, optional libraries and decoder provenance.

## Browser worker

The [browser worker guide](BINDINGS.md#browser-worker) covers ABI 1,
the dedicated worker, synchronous reads, progress and resource limits.

## C ABI

See the [C11 and C++17 example](BINDINGS.md#c-abi) for linking and
ownership of returned buffers.

### C prototypes

The [ABI 1 reference](BINDINGS.md#c-prototypes) lists all declarations,
status codes and buffer lifetime rules.

## Node.js, Go and .NET

See [Node.js, Go and .NET](BINDINGS.md#nodejs-go-and-net) for the native
addon, C ABI wrappers and examples of checking validation results.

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
| `vrfview::Options::with_sample_hz` and reads on the options object | Both remain available. To reuse a validated `SampleRate`, pass it to `with_sample_rate` and call `vrfview::read` or `read_path` with those options. |
| `run_cli` writing to process streams | Keep `run_cli` or use `cli::run` to supply writers. Include argument zero and handle command errors separately from the validation verdict. |
| Standalone analysis scripts under `tools/` | Use [`vrfkit_tools` routes](USAGE.md#python-commands). Only the [24 bridge adapters](REVIEW_V1.md#bridge-adapters) keep their old filenames. |

The browser and C ABIs stay at 1. The Python binding API stays at 1 and adds
synchronous streaming. Rebuild clients against the corresponding header,
stubs or JS module and rerun the cross-language checks before deployment.
