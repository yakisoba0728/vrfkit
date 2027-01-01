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
| `default-features = false` | Container, records, reader and gameplay. The engine enables portable Oodle decoding. | Native `scan`, `inspect`, `validate`, `diag`, `gameplay` |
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
[gameplay v1](USAGE.md#gameplay) or the SDK's `gameplay_json`.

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

When the question spans several types of event, select them with
`vrfkit::gameplay::timeline::EventMask`. For example, collect footsteps,
gunfire and damage together to review the seconds before a hit.

```rust
use vrfkit::{ReadError, gameplay::timeline::{self, EventMask, FullTimeline}};

fn engagements(path: &str) -> Result<FullTimeline, ReadError<timeline::Error>> {
    let mask = EventMask::FOOTSTEPS | EventMask::FIRING | EventMask::DAMAGE;
    timeline::read_timeline_path(path, mask)
}
```

`read_timeline` accepts bytes and `read_timeline_reader` accepts
`Read + Seek`. `EventMask::ALL` enables all 23 categories in one
main-stream pass. Each observer processes evidence in physical order.
After a successful read the collector resolves deferred evidence and
sorts by replay time, packet, tag and category sequence. Container events
without a packet sort last at the same time. The default limit is
1,000,000 output rows. Budget for the selected histories as well.

`FullTimeline` aliases `TimelineReport`. Its `counts` include zeroes for
enabled categories. A death and its fatal damage may describe the same
action. Use `events` for typed evidence and `to_json()` for a selection
of public fields with replay-local references. For physical-order
callbacks use [streaming](#subscribe-to-gameplay).

The 28 modules below have independent readers under `vrfkit::gameplay`.
Use them for details such as paired Spike attempts or status intervals.
`FullTimeline` selects events from 17 of these modules. Its other six
categories are gameplay, damage, firing, Spike, economy and doors.
`EventMask::CORE` selects the first five. Add `EventMask::DOORS` to
include [door events](#world-doors).

| Evidence to examine | Modules | In `FullTimeline` |
| --- | --- | --- |
| Replicated crosshair updates, zoom, posture and weapon transitions | `crosshair`, `zoom`, `mechanics` | Yes |
| Footstep events, minimap observations and pings | `footsteps`, `spotting`, `pings` | Yes |
| Ability casts, flashes, nearsight and status changes | `ability_casts`, `vision_effects`, `statuses` | Yes |
| Gadget lifetimes, agent-specific signals and world interactions | `gadgets`, `agent_mechanics`, `world::interactables` | Yes |
| Round transitions, orb pickups and Spike actions | `match_flow`, `spike_actions` | Yes |
| Buy requests, item custody, voice lines and cosmetics | `buy_requests`, `loot`, `voice_cosmetics` | Yes |
| Callout regions, melee impacts/backstabs and server/ping metrics | `regions`, `melee`, `performance` | No |
| Ability tuning, rule modifiers and checkpoint saved state | `rules_tuning`, `saved_state` | No |
| World clock/dilation, hold/corpse interactions and force/projectile physics | `world_clock`, `interactions`, `physics_forces` | No |
| Champion/ceremony recognition, owner loadout/charge state and seed diagnostics | `recognition`, `loadout_state`, `random_state` | No |

These histories are opt-in. Coverage varies by branch and event family.
A footstep cannot establish who heard it. A minimap update alone cannot
establish line of sight. Keep raw histories private, including crosshair
profile labels. `CrosshairHistory::to_redacted_json` omits those labels.

### World doors

Use `vrfkit::gameplay::doors::read_path(path)` or `doors::read(&bytes)`
for the opt-in main-stream projection. The facade re-exports
`vrf_game::world::doors`. To configure a reader yourself, use the builder's
requirements as shown below.

```rust
use vrfkit::{ReadError, ReplayReader, gameplay::doors};

fn door_history(path: &str) -> Result<doors::History, ReadError<doors::Error>> {
    let builder = doors::Builder::default();
    let reader = ReplayReader::new(builder.requirements());
    Ok(reader.project_path(path, builder)?.value)
}
```

`History.map` is `None` outside the measured global 13.11 build or when
the level cannot be resolved uniquely. A known map can still have an
empty `events` vector. Default gameplay, subscriptions and the CLI do not
request this projection.

| Exact 13.11 observation | Property table | Independent function table |
| --- | --- | --- |
| Bind, Breeze and Fracture proximity door, `TimedDoorEvac_C` | `DoorState` handle 17 and `Transition` 18, bounded 3-bit and 2-bit values | Empty `MulticastRoundBegin`, function 0 |
| Ascent A Heaven window, `RespawningDestructible_C` | `bHidden` 1 and `IsAlive` 15, including explicit false | `OnDie` 0 with `DamageCauser` in its own parameter table, and empty `RoundBeginBroadcast` 1 |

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

Add the `vrf-engine` crate directly to use `vrf_engine::seek`.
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
| `stream_gameplay(source, on_event, *, max_input_bytes=MAX_INPUT_BYTES)` | `EventCounts` |
| `to_vrfview_bytes(source, *, sample_hz=12, gzip=False, max_input_bytes=MAX_INPUT_BYTES)` | `bytes` |

Pass a regular local file as `str` or `os.PathLike`, or supply replay data
as `bytes`, `bytearray` or `memoryview`. Bare `bytes` always means data.
Mutable buffers and views are copied. File-backed inspection, validation
and streaming can avoid buffering the entire input. Gameplay reports and
viewer conversion read the full file. Use a positive integer no larger
than `vrfkit.MAX_INPUT_BYTES` (256 MiB) for the input limit. Empty inputs
fail. Viewer output is limited to 512 MiB, including LF or the gzip member.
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
Use `vrfkit_tools.dataframes` from the companion package for supported
JSON, gzip and Parquet inputs without the native extension.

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

Use [`@vrfkit/node`](https://github.com/yakisoba0728/vrfkit/blob/main/crates/vrfkit-node/README.md)
on Node.js 18 or later. Run `npm run build`, `npm test` and `npm pack`
in `crates/vrfkit-node` on the deployment platform. The native Node-API 8
addon supports CommonJS and ESM, with TypeScript declarations.
`supportedBuilds()` lists all registered branches. The async `Path` and
`Bytes` methods accept files and byte views respectively. With the default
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

The [Go package](https://github.com/yakisoba0728/vrfkit/blob/main/bindings/go/README.md)
uses cgo. `InspectBytes(data, true)` returns `([]byte, error)`. The
[`Vrfkit.Net` package](https://github.com/yakisoba0728/vrfkit/blob/main/bindings/csharp/README.md)
targets .NET 8 or later. `Replay.ValidateBytes(data)` returns validation
JSON. Both wrappers use the C inspection policy. Pass `true` explicitly
in Go. .NET enables redaction by default. Both wrappers support file
paths and memory, copy native results and free the original buffers.
Deploy the matching ABI 1 shared library
for the host architecture. Check `block_verdict` in validation JSON.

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
