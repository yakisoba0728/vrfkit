# Rust reader

`ReplayReader` runs the same main-stream parser, raw preservation and
typed overlay as `vrfkit export`. It lends records to synchronous callbacks.
The `validate` command shares its network framing and block verdict. Use
the Reader or `diag` for value-decoder counters.

Use a [pinned source checkout](ADOPTION.md#select-and-record-the-source).
This guide covers `main`, including [additions after 0.9.0](#additions-after-090).
For an older client, review the [0.9.0 migration](#migrating-from-082-to-090)
and [0.6.0 changes](../CHANGELOG.md#060). For an application next to the
checkout, add the following dependency.

```toml
[dependencies]
vrfkit = { path = "../vrfkit/crates/vrfkit", default-features = false }
```

Disabling default features removes Arrow, Parquet and Zstd. It does not turn
off the main-stream decoder or omit rows. Enabling the default `export`
feature builds the CLI's Parquet writers and the native viewer converter.
The converter uses the Rust backend of `flate2`. There is no separate
`vrfview` feature. The [v0.10.0 migration](#additions-after-090) covers
the reader and the lower-level crates.

## Read a replay

```rust
use std::convert::Infallible;
use vrfkit::{FieldValue, ReplayEvent, ReplayReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut unknown = 0_u64;
    let summary = ReplayReader::new().read_path("match.vrf", |event| {
        if let ReplayEvent::Records(batch) = event {
            for field in batch.fields {
                if matches!(field.value, FieldValue::None) {
                    unknown += 1;
                    // Inspect field.raw_bits for a retained payload.
                    // Clone a row only if you need to keep it.
                }
                // field.value_i64() / value_f64() / value_bool() / value_str()
                // read the typed slot as Option<_> (see "Typed values").
            }
        }
        Ok::<(), Infallible>(())
    })?;

    println!("{} fields without a typed overlay", unknown);
    println!("block verdict: {:?}", summary.block_verdict());
    Ok(())
}
```

### Typed values

`FieldRecord.value` is a `FieldValue` (re-exported by `vrf_export` and
`vrfkit`): `None | I64(i64) | F64(f64) | Bool(bool) | Str(String)`. At most one
`value_*` column is filled per row, so one tagged slot replaces four
`Option`s and keeps the record at 128 bytes or less. `value_i64()`,
`value_f64()`, `value_bool()` and `value_str()` each return `Some` only for the
matching type. All four return `None` for `FieldValue::None`.

Check `bit_count` for the width of the field. A zero-bit marker usually has
`raw_bits: None`, while an empty array leaf or a zero-bit RPC from a
brute-force ClassNetCache walk can carry an empty buffer. A successfully
decoded movement RPC retains its bit count and omits the raw payload.
A failed or partial movement decode preserves the full payload alongside
any moves already emitted. An overlay failure preserves the field's raw bits.
See [raw payload storage](PERFORMANCE_NOTES.md#raw_bits-smallvec-and-the-rejected-arena)
for the inline buffer and its allocation trade-offs.

The complete runnable example prints aggregate counts without printing
player identifiers or payload contents:

```bash
cargo +1.86.0 run --locked --release -p vrfkit --no-default-features --example stream_replay -- match.vrf
```

`read_path` opens the file read-only and reads it one container chunk at a
time. `vrf_container::read_replay_data` streams the declared archive into
the decoder. The Reader keeps the current decompressed chunk and at most
one prepared chunk ahead. Event bodies use a reusable buffer. The 256 MiB
`vrf_container::MAX_ENCODED_CHUNK_SIZE` cap applies to ReplayData and all
other chunk bodies read by this walk. Checkpoint, repeated Header and
unknown payloads are range-checked before seeking past them. Checkpoints are
counted as skipped by default. `read_path_with_options` can explicitly enable
snapshot callbacks, as described below. Metadata parsing buffers the format's
bounded info prefix and the declared Header payload, then releases them.

If you already have the bytes, `reader.read(&bytes, callback)` borrows them
without another whole-file copy. Both input paths use the same decode pass,
callback ordering and quality counters. The CLI commands (`inspect`,
`validate`, `gameplay`, `vrfview`, `diag` and `export`) share the file input source.
`export --checkpoints` adds an independent checkpoint cursor. See
[CLI file input](CLI_INPUT_STREAMING.md).

File-input memory scales with buffered Event and optional Checkpoint bodies,
current and prefetched decoded chunks, metadata and parser state.
An individual Event payload and Header payload are still buffered in full.
There is no fixed total-memory guarantee. The consumer controls how much
output it retains. The file path requires seeking. An arbitrary `Read` source
can instead use the explicitly capped whole-input mode described below.

Keep the input file unchanged until the read returns. File-backed input is
not an immutable snapshot. A detected length change or I/O failure aborts the
read, but a same-length concurrent rewrite is not guaranteed to be detected.
Use `read(&bytes, ...)` on an owned snapshot if that isolation is required.

The [input-streaming measurements](PERFORMANCE_NOTES.md#reader-file-input) record the
memory comparison, rejected scheduling experiment and exact evidence scope.

### Write a viewer bundle

With the default features enabled, use a single pass over a seekable file.
Here `bytes` contains the v1 viewer document. Keep the separate replay
summary private because it retains input metadata and GUID paths.

```rust
use vrfkit::vrfview::Options;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = Options::default().with_sample_hz(4)?;
    let (bundle, _private_summary) = options.read_path("match.vrf")?;
    let mut bytes = Vec::new();
    bundle.write_json(&mut bytes)?;
    assert!(!bytes.is_empty());
    let mut compressed = Vec::new();
    bundle.write_gzip(&mut compressed)?;
    assert!(compressed.starts_with(&[0x1f, 0x8b]));
    Ok(())
}
```

`write_json` emits compact JSON without a newline. `write_gzip` includes
a final LF in the compressed document. The [CLI](USAGE.md#vrfview) adds
the same LF to plain stdout, so the two CLI streams agree after inflation.
Use `counts()`, `layers()` and `diagnostics()` to check completeness.
Sampling defaults to 12 Hz, accepts 0 for distinct timestamps and rejects
rates above 1000. Memory includes movement rows and gameplay histories.

## Nonseekable input with an explicit byte cap

`read_bounded` accepts any synchronous `std::io::Read`, including a pipe,
stdin or `&mut dyn Read`. The caller must supply `max_input_bytes` and
`ReadOptions`. It buffers the complete encoded input, then calls the same
`read_with_options` decoder used for borrowed bytes. This is bounded
whole-input buffering; decoding and callbacks do not begin until EOF.
It does not seek or create temporary files.

```rust
use std::convert::Infallible;
use std::io;
use vrfkit::{ReadOptions, ReplayReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = io::stdin().lock();
    let max_input_bytes = 64 * 1024 * 1024; // application policy, not a default
    let summary = ReplayReader.read_bounded(
        &mut input,
        max_input_bytes,
        ReadOptions::default().with_checkpoints(true),
        |_| Ok::<(), Infallible>(()),
    )?;
    println!("{} snapshots completed", summary.checkpoints.chunks);
    Ok(())
}
```

The runnable example takes a mandatory decimal byte cap and prints only
aggregate counts after a successful read. On a shell supporting input
redirection:

```bash
cargo +1.86.0 run --locked -p vrfkit --no-default-features --example read_bounded_stdin -- 67108864 --checkpoints < match.vrf
```

| Condition | Behavior |
| --- | --- |
| EOF at or below the cap | Begin parsing and deliver the same callbacks, raw rows, summaries and checkpoint order as `read_with_options`. |
| Input exactly at the cap | Issue one additional one-byte read to distinguish EOF from excess input. That read can block. |
| One byte exceeds the cap | Return `ReadError::InputLimit { limit }` with no callbacks. Exactly one excess byte is consumed and no later read is attempted. |
| Empty input or zero cap | Zero permits only empty input. Empty input reaches ordinary preamble validation and fails as a container error. Zero never means unlimited. |
| Short read or `Interrupted` | Continue accumulating bytes; retry `Interrupted`, including during the EOF probe. |
| Other I/O error, including `WouldBlock` | Return the original error through `ReadError::Replay(ReplayError::Io(_))` before any callback. |
| First `Ok(0)` from a nonempty read request | Treat it as EOF; do not poll for later data. |
| Consumer rejection | Return the original `ReadError::Consumer(E)` and stop further callbacks. The complete input has already been consumed. |

The retained encoded length and requested capacity are capped at the limit,
and allocation grows as bytes arrive (a large limit is not reserved up front).
Allocation refusal is an I/O error with `ErrorKind::OutOfMemory`. The cap bounds
encoded bytes only, not decompressed chunks, parser state, GUID maps or data a
callback retains.

The method may wait for EOF indefinitely and cannot be cancelled by a
callback: put timeouts on the source. It reads from the source's current
position and never rewinds it. A source error or excess byte outranks any
parser or consumer error, because decoding has not started. EOF and the size
check do not validate the replay: later structural errors can still follow
provisional callbacks. Existing `read` and `read_path` defaults are unchanged,
`ReadError` is non-exhaustive (handle `InputLimit` if input refusals need their
own response), and the mode works without default features.

## Callback and ownership contract

| Notification | Meaning |
| --- | --- |
| `Metadata(&Preamble)` | Info and header, once before any decoded output. A full read has already checked the branch is supported. |
| `Records(ReplayRecords)` | Borrowed fields, movement samples, actor lifecycle rows and rejected partials from one packet. Empty batches are omitted. A final batch flushes unfinished partials. |
| `ContainerEvent(EventChunk)` | The native Event chunk and its exact declared payload. The payload is borrowed; unknown groups stay available. This is not an inferred gameplay event. |
| `Checkpoint(CheckpointEvent)` | Opt-in independent snapshot metadata, declarations, records and completion; never mixed with `Records`. |

Callbacks run synchronously in file order. Timestamps need not be sorted.
Field, actor and movement slices use reusable parser buffers and cannot outlive
the callback. Copy only the records you need. The final summary is detached
from the input and includes the final GUID/path snapshot, sorted by GUID.
An object path learned later must not be interpreted as proof that the same
mapping was already known at an earlier timestamp.

During the callback, `batch.schema` borrows the declarations and GUID
paths active at the end of that packet. Each checkpoint uses its own
tables. The final partial flush sees the end of its stream. Updates in
a later packet stay invisible even when its timestamp is earlier. This
view cannot distinguish two changes within one packet.

* `field(path, handle)` looks up the exact case-sensitive group and
  zero-based slot. It returns the rendered name and compatible checksum,
  including zero. Missing groups and undeclared slots return `None`.
* `PacketSchema::field_by_key(path, handle)` permits the cache's
  case-sensitive `Default__` and character `_Core` aliases. Choose
  `PacketSchema::field` when the full path itself is evidence.
* `slot_count(path)` requires an exact path and includes holes. Use this
  declared bound for a ClassNetCache function index. `declaration(row)`
  can recover an RPC argument's own handle. Ambiguous, changed or
  synthetic declarations can return `None`.
* `gameplay_tag(index)` looks up the network tag name.
* `guid(net_guid)` returns the registered path and optional outer GUID.
  An unknown GUID returns `None`. A top-level path has no outer.

**Callbacks are provisional until `read` returns successfully.** A later
container or frame error cannot undo records already delivered. If publishing
partial output would be wrong for your application, stage it and commit only
after the read succeeds and the relevant quality checks pass.

Return `Err(your_error)` from a callback to stop delivery. `ReadError::Consumer`
returns the original error type and value; no later callback runs. A frame
reader may finish unwinding its current chunk, but a later parser error does
not replace the consumer error. Parser and I/O errors use `ReadError::Replay`.
The portable Oodle reader rejects compressed quanta that request an
unsupported checksum. Bitknit and LZNA history is local to one archive.
A panic inside the third-party Oodle decompressor on corrupt compressed data is
caught and reported as a container error
(`ContainerError::OodleDecompression("decoder panicked: ...")`, wrapped in
`ReplayError::Checkpoint` inside a snapshot); the process-global panic hook
still prints the codec's panic message unless the application replaces it, and
a build with `panic = "abort"` cannot catch it.
The decompression helper notices cancellation at its next send. It may finish
its current decompression or scan intervening non-ReplayData headers first;
callback cancellation does not promise immediate termination of all I/O.
The API does not print errors or diagnostics automatically. Consumer panics
propagate normally.

`ReplayReader` is stateless: each call starts a fresh replay state. The same
reader can be reused and independent calls may run concurrently. Parallelism
across replays does not change the sequential ordering within one replay.

## Metadata without decoding

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("match.vrf")?;
    let metadata = vrfkit::ReplayReader::new().read_metadata(&bytes)?;
    println!("{}", metadata.header.replay_version.branch);
    Ok(())
}
```

Metadata parsing can describe an unsupported branch. A full read rejects it
before the metadata callback. Metadata-only success is not a decode check.

## Scope and quality

The default API decodes the **ReplayData stream and native Event chunks**.
Checkpoint snapshots are independent streams; default methods report them in
`skipped_checkpoint_chunks`. Opt-in checkpoint callbacks use the exact decoder
that drives `export --checkpoints`, including declarations and block boundaries.

`summary.block_verdict()` uses the exact `validate` acceptance rule. It covers
framed ReplayData blocks and its documented transport failures; it does not
cover checkpoints, all partial-reassembly rejections, type correctness or
complete gameplay understanding. `NoContentBlocks` is different from a pass.

Inspect the separate evidence:

- `network` contains complete replication counters, preserved unresolved RPC
  counts, lost-block counts, partial rejections and capped diagnostic events.
  The log keeps the earliest 16,384 events or stops before their combined
  actor and archetype path text would exceed 8 MiB, whichever comes first.
  The first omitted event closes the log, even for later events without
  paths. `NetStats::absorb` preserves this prefix across passes, and
  `diagnostics_dropped` counts every omitted event. Packet and bunch
  indices remain local to each pass, so keep each checkpoint's summary
  for identity.
  A failed or unfinished partial open retires only the actor that was live
  when its initial fragment arrived. If that actor is still live, the reader
  increments `failed_reopens_while_open` without emitting a synthetic close.
  A failure decoding the assembled open cannot retire a newer actor on the
  channel. An explicit close on the final fragment still closes the channel.
  Rejected fragments retain their raw payloads. An actor open requires a
  nonzero GUID. A null archetype supplies no controller path.
- `network.framing_residuals` and the `net_main` and `net_checkpoint` objects
  in `vrfkit diag` report four additional measurements, including zeroes.
  `malformed_packet_bits` counts the packet tail from the first failed bunch
  through the bit before the sentinel. If the sentinel is missing, it counts
  every supplied bit. `rep_layout_export_bits` counts entire unsupported
  export windows, including their discriminator. `package_map_tails` counts
  successfully read GUID lists followed by unused data, and
  `package_map_tail_bits` measures that data. The four diagnostics stay
  separate from `skipped_bits`, the flat `NetStats::counters()` list and
  the export manifest.
- `decode_counters` contains every existing sink counter, including zeroes.
  Missing names are not zero; new counters may be added in later revisions.
- `decode_error_count` counts all overlay failures. `decode_errors` retains up
  to 32 frequent identities; `stream_failures` retains up to 32 descriptions.
- `frame_skips`, trailing-byte counts, unknown chunks and non-finite frame
  times identify material that was not fully interpreted.
- Row counts describe the decode. In particular, `movement_rows` includes
  moves counted without materializing them. Successfully decoded movement may
  omit a duplicate raw RPC, as in the existing export. Raw field windows
  remain available alongside typed field values.

`vrfkit::run_cli(&args)` accepts an argument list beginning with the program
name and writes CLI output. It returns `Result<u8, ReplayError>`. A validation
verdict can be `Ok(1)` or `Ok(2)`. The executable prints dispatch errors and
exits with 1. It rejects non-UTF-8 arguments with 2 before dispatch.
Use `ReplayReader` to own the output and error handling.

### Resource limits

Each main stream and each enabled checkpoint has a separate `SchemaLimits`
budget. The defaults allow 4,096 groups, 1,048,576 declared slots including
holes, 256 path spelling changes or index replacements, 1,000,000 live GUID
mappings and 128 MiB of retained UTF-8 text. The text charge includes aliases,
leaves, field names, group paths and GUID paths. See
[Schema allocation limits](SCHEMA_LIMITS.md) for accounting and the separate
checkpoint path expansion limit.

Use `read_with_schema_limits` or `read_path_with_schema_limits` to choose
budgets for one complete main-stream read:

```rust
use std::convert::Infallible;
use vrfkit::{ReplayReader, SchemaLimits};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let limits = SchemaLimits::default()
        .with_max_groups(1_024)
        .with_max_field_slots(65_536)
        .with_max_guids(250_000)
        .with_max_retained_string_bytes(64 * 1024 * 1024);
    let summary = ReplayReader::new().read_path_with_schema_limits(
        "match.vrf",
        limits,
        |_| Ok::<(), Infallible>(()),
    )?;
    println!("{} movement rows", summary.movement_rows);
    Ok(())
}
```

For bytes already in memory, call
`reader.read_with_schema_limits(&bytes, limits, callback)`. The configured
cache accumulates declarations across every ReplayData chunk of this read.
Each call starts fresh. `read` and `read_path` use `SchemaLimits::default()`.

Zero groups rejects any group declaration. Zero slots permits only empty
groups within the group limit. Larger budgets let an input request more
storage. These limits leave input buffers, native Event payloads, decompressed
chunks and consumer storage outside the cache budget.
`read_path_with_schema_limits` reads chunks like `read_path` and skips
checkpoints. Use `ReadOptions::default().with_schema_limits(limits).with_checkpoints(true)`
to apply the same policy to the main stream and each independent snapshot.

A group or slot budget refusal fails the read before allocating the new slots.
Earlier callbacks remain provisional, and no successful summary is returned.
The error reaches the Reader through `ReadError::Replay`; its
`std::error::Error::source()` chain retains `SchemaError::ResourceLimit` with
the actual resource, requested amount and configured limit. `SchemaError` is
re-exported by `vrfkit` so callers can downcast sources without parsing error
messages. Malformed schema errors retain their distinct typed causes too.
A consumer error still returns the original `E` and takes precedence over a
later schema refusal encountered while the current frame chunk unwinds.

Lower-level integrations can continue using
`vrf_schema::NetGuidCache::with_limits` directly. Creating a separate cache
does not configure a `ReplayReader` call.

## Declaration-checked wire values

For a native [credit history and purchase ledger](GAMEPLAY_API.md#credit-histories-and-purchases),
use `gameplay::economy::read_path`. Its builder checks each selected raw
field against packet declarations. It can share a read with other consumers.

Two low-level checks are available in `vrf-decode`.
`measured_version(branch)` accepts an exact full measured replay branch and
returns its suffix, preserving `china-` where present. Individual routes
can have narrower coverage. `is_zero_padded(raw, bits)` checks both the
exact number of stored bytes and any unused high bits in the last byte.
It makes no claim about the payload layout.

Use `ReadOptions::with_wire_routes(&[Route::MultiContents])` to select
the observations you need alongside the original field rows. Pass
`with_wire_values(true)` to select `wire::Routes::ALL`. There are three
counts with different meanings.

| API | Scope at this revision |
|---|---|
| `wire::Route::ALL` | Deprecated fixed array of the original 31 routes. Code denying deprecations must migrate. |
| `wire::Route::SUPPORTED` or `Route::all()` | Slice or iterator over all 55 supported reader routes. `Routes::ALL` is the corresponding selection. |
| [Measured array routes](DATA.md#structured-array-children) | 18 export expansions with [build-specific admission](LEGACY_BUILD_SUPPORT.md#measured-array-routes). Reader selection leaves them unchanged. |

`with_wire_routes` replaces the earlier selection for both the main stream
and enabled checkpoints. `with_additional_wire_routes` unions it with the
new slice. Repeating a route is harmless. An empty slice or
`with_wire_values(false)` disables capture, the default.

`batch.wire_routes` and `counts.routes` identify the selected routes even
in an empty packet or snapshot. `counts.iter()` still reports every
route in `Route::SUPPORTED` order. Use `counts.routes.contains(route)` to
distinguish an unselected route from a selected route with zero
observations. `counts.routes.iter()` visits just the selected identities.

The reader checks the full replay branch, the current object or
function group, the parameter handle, and
the names and checksums of the live declarations. Each array must consume
its entire declared window. Asset words must be contiguous in one content
block on the same channel, actor and object. This option leaves the raw
rows, overlay, field ordinals, Parquet schemas and existing counters intact.

```rust
use std::convert::Infallible;
use vrfkit::{ReadOptions, ReplayEvent, ReplayReader, wire::{Route, Value}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut writes = 0_u64;
    let summary = ReplayReader.read_path_with_options(
        "match.vrf",
        ReadOptions::default().with_wire_routes(&[Route::MultiContents]),
        |event| {
            if let ReplayEvent::Records(batch) = event {
                for observation in batch.wire_values.unwrap() {
                    let source = &batch.fields[observation.fields.clone()];
                    if let Ok(Value::MultiContents(delta)) = &observation.value {
                        assert_eq!(source.len(), 1);
                        writes += delta.writes.len() as u64;
                    }
                }
            }
            Ok::<(), Infallible>(())
        },
    )?;
    let counts = summary.wire_counts.unwrap();
    let items = counts.get(Route::MultiContents);
    assert_eq!(writes, items.elements);
    println!("{} updates, {writes} item writes", items.decoded);
    Ok(())
}
```

| Route | What the observation contains |
|---|---|
| `SlotModifiers` | Two component references on earlier builds or two inline slot and compatibility byte pairs. |
| `MultiContents` | The new capacity and explicit zero-based writes. Capacity zero clears the list. An absent index carries no new reference. |
| `AttachmentDataAssetIds` | One or two complete asset IDs, each four signed words in A, B, C, D order. |
| `Skin`, `SkinLevel`, `Charm`, `CharmLevel`, `Chroma` | One complete four-field asset ID. The route comes from the chained member checksums. No catalogue names are inferred. |
| `TeamSwitches`, `AllSwitches` | The voice request's switch pairs, including the explicit empty pair. Only team requests have carried two pairs. |
| `SpecificAllies` | Two actor references in a team voice request. Playback is unknown. |
| `PredictedForceModules` | An explicitly empty array or one module with source, module, character, duration, replicated timestamp, respawn number and context actor. |
| `ForceCleanup` | Unique handle numbers and three-bit module codes in wire order. |
| `TrackedRewards` | New capacity and sparse writes to the nine reward words, name, localized text history, instances, grant strategy and source. |
| `InputCapture` | A main-stream controller call with a signed player ID and a typed `InputEvent`. The two consecutive parameter rows belong to this single RPC. |
| `EffectStop` | One main-stream continuous-effect stop with its ID, source, local and transient flags, optional numeric stop code and optional movement clock. |
| `MeleeImpact` | One main-stream hit result with trace, impact, references, bone name and optional backstab flag. |
| `ActiveEffects` | One complete `ServerActiveEffects` array with source, class, flags, transform members, clock and tagged float, vector and object lists. |
| `AbilityTunings` | One complete `ReplicatedAbilityTunings` array with the live tag name, numeric type code, four explicit value fields and the class package when present. |
| `HaloAction` | A character's complete `UpdateHalosEvent` with an optional numeric communication action. |
| `BombBeep` | A timed bomb's complete `MulticastBeep` with an optional numeric tick state. |
| `ZoomTransition`, `ZoomCooldown` | Two-bit `TransitionState` and `CooldownOption` codes with the source component identity. |
| `VoiceEvent` | Wwise event NetGUID, name and outer package within a team or all-player voice request. |
| `VoicePriority` | The request kind and transmitted three-bit priority code. |
| `GameplayEffects` | One `ActiveGameplayEffects` FastArray delta with signed keys, deletion IDs and all changed items, including both nested arrays and context references. |
| `DamageBase`, `DamagePoint` | A complete main-stream damage notification including optional credit, icon, assist and section fields. Point adds two impact positions, a direction, a normal and bone and penetration evidence. |
| `Heal`, `OverhealDecay` | The amount and the transmitted section result and signed delta. Each omitted heal source stays absent. |
| `SectionLifeChange` | A complete ordered section broadcast with server status, character, clock, respawn number and event index. |
| `ActiveBlinds`, `SelectedV2` | Sparse BlindManager updates and the complete selection table respectively. |
| `RoundResults` | Round entries including explicit eliminated-team lists where transmitted. |
| `TripWire`, `EntranceResults`, `ExitResults` | Paired marker hits and directional trace results. A hit alone does not establish damage. |
| `ActorList`, `RequestedIgnoreActors` | Transition slots and ordered projectile ignore references, including unresolved IDs. |
| `TemporaryDeathBase`, `TemporaryDeathPoint`, `DownedBase`, `DownedPoint` | Life changes on notifications. A damage call may repeat them. |
| `RiftReplenishTimes`, `RiftStartTimer` | Replenishment updates and the two timer arguments. |
| `DebuffRevealedCharacters`, `DebuffRevealedActors`, `LastRevealSource` | Team reveal deltas and source actor, including an explicit clear. |
| `ArmorClearOwner`, `ArmorSetOwner`, `ArmorSetLife` | Attached armor ownership and life calls. |
| `LocationPlay`, `LocationStop` | Replay effect playback and stops. Some play calls have no shot. |
| `ResetForRespawn`, `Resurrect` | Reset pose and paired player states with any transmitted kill counters. |

`wire::aliases` and `wire::enums` are independent projections outside these
route totals. `ReplayRecords::wire_at` looks up a companion by packet-local
field index. Keep `Observation::source` paired with that packet.

An enabled batch with no matches has `Some(&[])`. Disabled capture uses
`None` for both `wire_values` and `wire_counts`. Observation ranges index the
current packet's `fields` slice and restart with each callback. A single
parameter observation covers just its parameter, even if another part of
that RPC requires a raw fallback. `InputCapture`, `EffectStop`,
`MeleeImpact`, `HaloAction`, `BombBeep` and the five health routes check a complete call and
cover its parameters or the refused call's retained rows. Check the enclosing read's quality counters too.

`Counts::iter()` covers every supported route, including zeros. Each
`observed` is either `decoded`, `unmeasured` on this branch, a declaration
refusal, or a wire error. Refusals keep their source range and typed error.
Successful `consumed_bits` counts retained payload windows, including
internal framing. Whole-call routes with parameter rows exclude the outer
RPC headers and terminator. `elements` counts explicit writes or complete
calls, and `leaves` counts their members or direct arguments.
Each enabled checkpoint reports its own counts in `CheckpointEvent::Summary`.
Keep references in the scope that supplied them.

For `VoiceEvent` and `VoicePriority`, `VoiceRequest` records whether the
function was `TriggerVOLineToTeam` or `TriggerVOLineToAll`. Each observation
covers one parameter and checks the source component, its outer actor
and the current parameter declaration. A request can include additional
recipient flags. Hearing and playback cannot be established from these
parameters. Keep repeated requests and any adjacent raw fields.

For `ZoomCode`, use the observation's route to distinguish the two
properties. `ZoomMultiplier` can send either one. `AnimatedZoom` has sent
only `CooldownOption` with value 1. The reader checks each property's live
declaration and its component's name and owning actor. A zero is a real
write. A missing write supplies no value. Repeated writes stay separate.

For `HaloAction` and `BombBeep`, `None` means an exact nine-bit call without
an argument. A value requires the correct live parameter group. An empty
call may precede that group, but a conflicting declaration still fails.
Each call contributes one element. For a present argument, count one leaf
and its seven or three bits. For an empty call, count zero leaves and the
nine bits of the complete source row. On 13.09 only empty beeps were
observed. The standalone decoder is
`vrf_decode::notifications::Notification::decode_rpc`. No action labels
or audible playback are inferred.

For `InputCapture`, the exact RPC includes a clear prefix, canonical
headers for `PlayerID` then `InputEventData` and a final zero handle.
Each decoded call contributes one element, two leaves and the combined
bit count of its two parameter windows. The outer RPC header bits do
not belong to either window. A checkpoint or an unsupported input
branch yields no decoded controller input. The standalone
`vrf_decode::input_event::Layout::for_branch` gives a reusable decoder
for `decode_rpc` and the single-parameter `decode`. See
[Input events](INPUT_EVENTS.md) for the six variants and their limits.
A controller ID is independent of a NetGUID. The equip trailer remains
a separate flag. No input alone proves a completed action. For preceding
state, character and item writes, see
[`gameplay::InputTimeline`](GAMEPLAY_API.md#controller-inputs-and-inventory).

For `EffectStop`, the first row's object NetGUID names the
`EffectManager`. Its outer must match the row's actor NetGUID. Keep the
manager and all four ID members together. A stop may repeat or have no
corresponding play. The two source forms are FName index zero and the
unnumbered inline name `DedicatedServerWorldSourceID`. The only measured
two-bit `stop_effect_type` is `Some(1)`. No label is established.
An omitted code or clock stays `None`, and the transmitted clock value
`-1.0` stays `Some(-1.0)`. Each call counts as one element with four
to six parameter windows. `consumed_bits` sums those windows. The
standalone `vrf_decode::continuous_effects::Layout::decode_stop` checks the
whole RPC including its clear prefix, parameter order and exact terminator.
Its caller must verify the declarations and manager identity.

For `ActiveEffects`, the source is the parent field only. Its bit count
includes all framing. `elements` counts transmitted items and `leaves`
counts each item's direct members once, including one per transmitted
tagged list. The reader checks the `EffectManager` outer, class packages,
live member declarations and gameplay tag names. `Tagged::tag_index` is
local to the current pass. `vector_249` keeps the three transmitted doubles
without assigning the unnamed vector a meaning.

Each checkpoint is independent. An absent member stays `None`, an explicit
empty list is `Some(vec![])` and a zero NetGUID is `Some(0)` for a present
optional reference. The first item normally has a full set of scalar and
transform members. Only 13.04 had the measured sparse first item. Later
checkpoint items can contain just the effect ID, class and clock. An empty
`VectorValues` with neither child declared is accepted only in checkpoints
on 13.01, 13.02, 13.04 and 13.05. A partially declared pair is refused.

For an isolated parent, use `vrf_decode::continuous_effects::Layout::for_branch`
and `decode_active` with the original `SnapshotScope`. This decoder checks the
array bytes and layout. Its caller must check the declarations and references.
A snapshot alone establishes neither a play nor a stop.

For `GameplayEffects`, `GameplayEffectSource` distinguishes six retained
windows. The reader checks the owning actor and component, the replay
branch, the stream, the 37-slot ClassNetCache declaration and the 63-slot
component group. Changed items require all fifteen direct member signatures,
the nested signatures actually transmitted, and live definition and attribute
owner paths. The wall trap routes also require its current actor class.

| Source | Window charged to `consumed_bits` |
|---|---|
| `AbilitiesAndBuffs`, `Chained` | The handle-1 body only. The reader also checks the original enclosing header, exact end and body equality. |
| `Named` | The retained `ActiveGameplayEffects` parent. Parameter fragments alone produce a refusal. |
| `RepLayoutTail`, `WallTrap`, `WallTrapTail` | The complete preserved window including the handle and length prefix. |

Only `Chained` and `RepLayoutTail` have measured checkpoint layouts.
`elements` counts each deletion and change. `leaves` counts one ID per
deletion and fifteen direct member windows per change. The modified
attributes and evaluated magnitudes are independent lists. Keep source,
causer and associated NetGUIDs local to the same stream. A reference
alone does not establish player credit. The original stand-alone decoder
also accepts unaligned windows via `gameplay_effects::decode_reader`.
Use `class_net_cache_body` to check and strip one exact envelope. The
[gameplay effect history](GAMEPLAY_API.md#gameplay-effect-histories)
joins main-stream observations by actor, component and replication ID.

For `AbilityTunings`, each `AbilityTuning` has a `tag_name` resolved in the
current pass, the six original `values` and the outer `class_package` of
a nonzero class reference. Keep the boolean, signed integer, float and
class NetGUID together. A true boolean can coexist with a nonzero class.
The three-bit `type_code` stays numeric. A transmitted zero NetGUID has
`class_package == None`. A missing class registration for a nonzero reference
rejects the entire observation.

The reader checks the owning `AbilityTuning` component, all seven declarations,
unique `AbilityTuning.` tags, class packages, and exact member windows. The
measured arrays contain 1 through 7, 9, 10, 14 or 19 elements. They occurred
on 12.09, 12.11, 13.01, 13.02, 13.04 through 13.06, 13.08 through 13.11 and
china-13.11. Each element counts as six leaves. The source covers just the
parent. `vrf_decode::replicated::ability_tunings` checks its bytes alone.
The caller supplies declaration and registry checks when using it directly.

For `MeleeImpact`, the source row identifies the weapon and its melee
attack component. The hit result has separate NetGUIDs for the physical
material, hit actor and hit component. Zero is a null reference. A hit can
carry an actor with no component, or a bone name without an actor. The
reader checks the source component's outer, the material package and
every nonzero hit component's outer in the live GUID cache.

The trace fraction locates the hit along `trace_start` to `trace_end`.
Positions retain whole replay units. Divide each signed normal component
by 32767 for its fixed-point value. An omitted impact point, impact normal,
penetration depth, item or backstab flag stays `None`. The only transmitted
backstab value observed was true. A hit alone establishes neither damage
nor a kill. One call counts as one element with one or two parameter
windows. The layout was observed on 26 of the 29 measured builds. It is
disabled on 12.10, 12.11 and 13.00, and in checkpoints.

For a standalone `HitResult` field use `vrf_decode::melee::decode` on
`raw_bits` and `bit_count`. Use `vrf_decode::melee::decode_rpc` on the complete
bounded RPC to preserve the backstab argument. Both require the caller to
check the exact melee declarations, branch and references.

For `TrackedRewards`, resize the list first and apply each write at its
zero-based index. An omitted member retains its prior value, which may be
unknown. A capacity of zero clears the list. The measured one-slot update
with no writes has `trailing_zero == true`. The reader requires the parent
at handle 21 through 12.03 or 18 from 12.04 and checks all fourteen member
declarations, including those with no writes. It reads the original parent
window even on builds without exported child rows.

Each `RewardWrite::words` entry is `Option<[u8; 4]>`. For example,
`write.words[1].map(u32::from_le_bytes)` preserves the transmitted bit
pattern and distinguishes a missing entry from a written zero. The samples
do not establish signedness or an engine type. The localized name is a
complete `FTextTree`, with ordered format arguments and string-table keys.

For a lower-level caller, `vrf_decode::replicated` exposes the standalone
window decoders. That caller must check the branch, group, parent and
member declarations before invoking them.

### Damage and health calls

For a full history, see [damage and health histories](GAMEPLAY_API.md#damage-and-health-histories).
Pass `vrfkit::wire::health::ROUTES` to `ReadOptions::with_wire_routes` for
the five broadcasts. Match `Value::Health(call)` and then `call.update`.
The reader checks one original RPC at a time, including its prefix, packed
argument positions and widths, and the final terminator. A reserved slot
with a missing function name contributes a refusal. A failed check never
produces a partial typed call. All five routes use the main stream.

`call.rpc_bits` measures the original bounded call. `call.parameter_bits`
is the sum of its direct fields and equals its contribution to
`consumed_bits`. Each successful call contributes one element and
`call.parameter_count` leaves. The observation also spans every expanded
section row immediately preceding its parent. The reader compares their
names, coordinates, widths, bits and typed values with the original list
and counts the list only once.

- `Update::Damage` keeps taken and dealt damage separately. `point` is
  present only on Point notifications. A missing section array is allowed
  only on the measured post-death form. A zero component in a present
  section stays zero. An indexed bone zero has no inline name.
- The damage icon first appears in the 13.10 layout. A present zero byte
  carries no inferred icon label. Assists preserve the raw player-state
  reference, equipment role and tag index. The live declarations supply
  static equipment packages and tag names. Resolve dynamic actors in the
  same main stream before attributing an assist.
- `Update::Heal` distinguishes an omitted instigator, pawn or causer from
  an explicit null. The shorter forms require a matching placed actor or
  a measured character, section and branch. For a placed actor, `placed_actor`
  preserves the object, world and section names from the live registry.
- `Update::OverhealDecay` and `Update::SectionLifeChange` retain section
  signs exactly. Treat the section result and delta as separate observations.
  Summing the deltas does not establish a character's total health.

For a standalone array, select `vrf_decode::life_changes::Layout` by the
verified function and parent slot. Its `decode` method requires one exact
nonempty list. The caller checks the group, member declarations, expected
count and any emitted child rows. `damage_assists::Layout::for_branch`
disambiguates the two three-member assist layouts.

## Movement source identities

Each `ReplayEvent::Records` batch supplies `movement_provenance` in the same
order and with the same length as `movement`. It identifies the actual initial
and completing packets, actor/object/channel, content block, RPC callback,
sparse update index, property occurrences and move ordinal. The default Reader
captures this companion slice. Consumers can borrow it or clone selected rows.
The CLI's existing Parquet schema and collection path remain unchanged.

When you only need fields, actor changes or gameplay evidence, pass
`ReadOptions::default().with_movement_rows(false)`. The decoder still
checks the complete RPC. The packet's `movement_count` includes every
decoded move up to a failure. The `movement` and `movement_provenance`
slices stay empty and `movement_wire` is `None`. A failed RPC retains the
same raw payload in `fields`. The main and checkpoint `movement_rows`
totals include these moves. With row capture enabled, `movement_count`
equals `movement.len() as u64`.

Disabling rows also turns off wire capture for movement. A subsequent
`with_movement_wire(true)` enables both. This is independent of
`with_wire_routes`, which controls companion values for field rows.

With [`ReadOptions::with_movement_wire(true)`](MOVEMENT_PROVENANCE.md#optional-move-fields),
`movement_wire` adds one `MovementWire` per move in main and enabled
checkpoint batches. This includes successfully decoded prefixes even when
the full RPC is also preserved. The field is `None` by default.

For a single bounded RPC, `vrf_movement::RpcDecodeReport::decode` and
`decode_raw` return both `counts` and an optional outer framing `failure`.
`counts.error_count` counts recoverable losses separately. Check
`report.requires_raw()` before discarding the original RPC. A decoded
prefix can survive even when the batch ends on a broken property header.

See [Movement provenance](MOVEMENT_PROVENANCE.md) for field definitions,
repeated-property limits and the streaming diagnostic example. Numeric values
and timestamps are not used to guess transport identities. A context describes
the emission observed by this decoder; later empty replacement properties or
failed streams must not be treated as proof of a final gameplay state.

## Field declaration chronology

`vrf_schema::read_net_field_exports_with` visits each complete
`FieldExportCommand` in order, including index references and commands
without a field. Its borrowed `group` includes any size increase by this
command and still holds the previous entry at the handle. Inspect `field`
to see the incoming descriptor, including out-of-range handles. The ordinary
reader still consumes, stores and counts entries as before. A later failure
does not retract earlier callbacks.

`vrf_frame::walk_frames_with_exports` takes the same arguments as
`walk_frames_detailed` with one additional callback before the packet
callback. It receives a `FrameExport` with the command, frame index, time
and first packet index. Both indices restart at zero per decompressed
ReplayData chunk. Commands precede the frame's packets. Distinct frames
can have equal times or no packets. Accumulate the returned `FrameWalk`
counts across chunks to compare with `fields.packet_id`. Checkpoints
carry their own tables.

See [field_exports.rs](../crates/vrfkit/examples/field_exports.rs) for a
complete walk with exclusive packet ends and a final accounting check.
The example reads one ReplayData chunk at a time from a stable, seekable
file. The file reader limits the Header payload to 16 MiB and each
ReplayData payload to 256 MiB, with a separate 256 MiB plaintext limit.
The [RPC audit](RECOVERED_RPCS.md) joins these commands to the final
manifest. The frame containing a declaration can hold many unrelated
calls.

## Compatibility

The library and the CLI share one parser and decoder, so both inherit the
fixes and resource policies of the source revision in use. The reader leaves
CLI arguments and Parquet column schemas unchanged: Rust consumers can replace
subprocess execution with callbacks for main and checkpoint records, and the
CLI remains available for staged Parquet publication.

Source API compatibility is not promised across revisions. Pin an exact
revision ([adoption guide](ADOPTION.md#select-and-record-the-source)), commit
the application's Cargo lockfile for reproducible dependencies, and review the
[changelog](../CHANGELOG.md) and [migration notes](#additions-after-090)
before updating the pin.

### Typed schema errors

`FrameError::Schema` holds a `vrf_schema::SchemaError`, not a rendered
`String`. A caller that constructs or destructures that variant matches the
schema variant to tell resource policy from corrupt data, and calls
`error.to_string()` when a string is needed. The formatted CLI message is
unchanged, and the standard error source chain retains the schema cause rather
than ending at the frame boundary.

Existing `ReplayReader`, `ReplayReader::new()`, `Default`, `read` and
`read_path` calls remain valid. The configurable methods are additive, and
default limits, CLI arguments and Parquet schemas are unchanged.

## Optional checkpoint callbacks

```rust
use std::convert::Infallible;
use vrfkit::{CheckpointEvent, ReadOptions, ReplayEvent, ReplayReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let summary = ReplayReader.read_path_with_options(
        "match.vrf",
        ReadOptions::default().with_checkpoints(true),
        |event| {
            if let ReplayEvent::Checkpoint(CheckpointEvent::Records {
                checkpoint, records, blocks,
            }) = event {
                // These packet/GUID namespaces belong only to this snapshot.
                let identity = &checkpoint.identity;
                let _ = (identity, records.fields, blocks);
            }
            Ok::<(), Infallible>(())
        },
    )?;
    println!("{} snapshots completed", summary.checkpoints.chunks);
    Ok(())
}
```

`read_with_options(&bytes, options, callback)` provides the equivalent borrowed
slice input. `stream_checkpoints` is a runnable example that prints aggregate
counts only and works without default features:

```bash
cargo +1.86.0 run --locked -p vrfkit --no-default-features --example stream_checkpoints -- match.vrf
```

Every snapshot is decoded at its container position. Its callbacks are:

1. `Metadata`: observed zero-based checkpoint index, wire ID, group, metadata,
   both wire header timestamps, archive size and trailing-byte count. Wire IDs
   may repeat; use index plus ID. Frame timestamps remain unchanged in records.
2. `GuidEntry`, `ExportGroup`, `ExportField`: exact declaration order, including
   original path variants, flags, sparse slots, checksums and FName metadata.
3. `Records`: one packet's field/actor/movement/provenance/partial rows and
   exact content-block boundaries. Batches with only empty blocks are delivered.
   Rejected partials are flushed before completion, labelled `checkpoint` and
   with their own checkpoint ID. Movement is a snapshot observation, not a
   timeline update; the CLI continues to count and omit checkpoint movement.
4. `Summary`: this snapshot's detached counters, final GUID snapshot and limited
   diagnostic lists. Clone it inside the callback to keep it. Empty snapshots
   still produce metadata and a summary, with zero frames or records as observed.

Each snapshot starts a fresh parser, channel map, schema cache and GUID map.
Its packet IDs restart from zero; main packet IDs continue independently.
The `CheckpointBlockRecord.field_row_start` value addresses the combined
checkpoint field stream across all snapshots, matching the CLI table contract.
The block index restarts for each snapshot. Main summary counters, final GUIDs
and `block_verdict()` retain their original main-only meaning. The separate
`summary.checkpoints` contains completed snapshot totals; detailed counters
are available in each snapshot summary, including all nine native component
counters. Enabling checkpoints makes `skipped_checkpoint_chunks` zero because
every encountered snapshot must complete for a successful return.

File input buffers one checkpoint body in the reusable event/checkpoint buffer
and its decoded archive. It does not retain all snapshots or a whole-file copy.
Record slices and declaration references are callback-scoped. Callers own any
retained copies. Each cache has its own [resource limits](#resource-limits).
Total memory also depends on buffers, parser state and retained output.

Checkpoint GUID declarations also have a separate fixed 256 MiB cumulative
resolved-path byte budget, including repeated/indexed paths. Excess is reported
as a typed `SchemaError::ResourceLimit` before the refused entry's callback or
cache insertion. It resets per checkpoint independently of `SchemaLimits`.
See [checkpoint path expansion](SCHEMA_LIMITS.md#checkpoint-guid-path-expansion).

### Failure ordering and migration

Packet IDs start at zero and must fit the signed 32-bit network reader
interface. The reader reports `FrameError::CountOverflow` before delivering
a packet whose ID would exceed `i32::MAX`. It also reports this error if
the frame total would exceed `u32::MAX` across chunks.

Reader traversal stops at the first structural failure in file order. An
earlier invalid checkpoint wins over a later main chunk, even if the main
prefetch worker already found its error; an earlier main failure wins over a
later checkpoint. An original consumer error outranks a later error encountered
while the current frame walk unwinds. No later callback runs after that error.
No final `ReplaySummary` is returned on any failure. A checkpoint `Summary`
signals only that snapshot's completion and remains provisional until the
enclosing call succeeds. In contrast, the CLI retains its existing concurrent
two-pass policy: it joins the checkpoint worker and a main-pass error takes
precedence. The callback ordering contract is sequential and intentionally
does not promise that parallel CLI error ordering.

Existing reader constructors and methods remain valid and retain checkpoint
skipping. `ReplayEvent` was already `#[non_exhaustive]`; external exhaustive
matches already needed a wildcard. Handle its new `Checkpoint` variant only
when opting in. `ReplayError::CheckpointSchema { checkpoint, error }` replaces
the old CLI-only rendered usage error for checkpoint table/schema failures.
Its displayed text is unchanged, and its source retains the typed
`SchemaError`, including resource refusals. `ReplayError` is
`#[non_exhaustive]`, so matches need a wildcard; it also has
`UnsupportedBranch` and a `Checkpoint` wrapper for container and frame
failures inside a snapshot. The wrapper retains the zero-based chunk index
and any wire ID read before the failure, including failures in the rest of
the header. At the container layer, `parse_checkpoint_chunk_with_id` returns
that optional ID alongside the original `ContainerError`. See the
[0.6.0 breaking changes](../CHANGELOG.md#060) for earlier callers.

## Direct checkpoint reads

For a file-backed snapshot query, open a `CheckpointReader`. The index
uses file order and stores the transmitted times separately. It works
without the `export` feature.

```rust
use std::convert::Infallible;
use vrfkit::{CheckpointEvent, CheckpointReader, ReadOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut file = CheckpointReader::open("match.vrf")?;
    let Some(location) = file.at_or_before(90_000) else {
        return Ok(());
    };
    let mut fields = 0_u64;
    let summary = file.read(location.checkpoint_index, ReadOptions::default(), |event| {
        if let CheckpointEvent::Records { records, .. } = event {
            fields += records.fields.len() as u64;
        }
        Ok::<(), Infallible>(())
    })?;
    assert_eq!(fields, summary.field_rows);
    println!("{} fields at {} ms", fields, location.time1);
    Ok(())
}
```

- `metadata()` returns the preamble. `checkpoints()` lends the locations in
  file order. Each has the zero-based checkpoint index, absolute outer
  header offset, chunk payload size, archive size and both header times.
- `at_or_before(ms)` selects the greatest `time1` at or below the requested
  time. Ties select the later file ordinal. Times may be out of order.
  The result is `None` before every snapshot. The reader returns the
  snapshot itself and makes no claim about the state between snapshots.
- `read(index, options, callback)` emits only that checkpoint's callbacks,
  including its summary, and returns the detached summary on success. An
  explicit seek always reads its target. The `checkpoints` option only
  controls stream traversal. Schema limits, movement and wire options apply
  to each read. Block `field_row_start` begins at zero in each direct read.
  Sequential callbacks retain the global checkpoint table offset.
- Repeated reads, backward seeks and reads after a failed callback or
  archive all start with fresh decoding state. Unknown ordinals return
  `ReadError::Replay(ReplayError::CheckpointIndex { .. })` before callbacks.

For a typed view of [saved cast positions](GAMEPLAY_API.md#saved-cast-positions),
pass the open index to `gameplay::abilities::read_checkpoint`. It returns
the selected snapshot and its ordinary `CheckpointSummary`. Player and
character evidence from the completed snapshot stays separate from the
evidence available at the original field.

Opening validates the preamble, outer extents and checkpoint headers.
Malformed headers stop indexing. The scan skips archive bodies, ReplayData
and Event bodies. Unsupported branches can still be indexed. Reading a
valid ordinal checks branch support before fetching the body. Selected
snapshots use the stream decoder and its size limits. The index holds no
account or declaration text from the snapshots.
`open_with_limit(path, maximum)` bounds the retained location count. The
default is 1,048,576 entries and refusal is
`ReplayError::CheckpointIndexLimit`. The reader reuses one encoded and one
decoded buffer across seeks. Keep the file unchanged while it is open.
Length changes and selected header mismatches can be detected, but this
cannot guarantee isolation from concurrent same-length edits.

At the container layer, `vrf_container::read_checkpoint_header_with_id`
reads the three bounded strings and three fixed words at the start of a
range-checked checkpoint payload. The returned `CheckpointHeader.archive`
range is relative to the payload and the input is left at its start.

## Migrating from 0.8.2 to 0.9.0

The 0.9.0 release added `inspect --json`, new manifest keys and summary
lines. It kept the Parquet column schemas. Pin an exact revision and check
these Rust API changes at compile time.

| Crate | Change |
|---|---|
| `vrf-export` | `FieldRecord.value_i64` / `value_f64` / `value_bool` / `value_str` fields became getters over one `FieldRecord.value: FieldValue` (`None`, `I64`, `F64`, `Bool`, `Str`). Replace `rec.value_i64` with `rec.value_i64()` and construct with `value: FieldValue::I64(..)`. `CheckpointBlockRecord`'s six path fields are `Option<Arc<str>>` (shared with `NetGuidCache`; `get_path_arc_by_guid` / `get_outer_path_arc` are new) instead of `Option<String>`: deref or `.to_string()` where a `String` was expected. |
| `vrf-net` | `ReplicationReader::process_packet`, `finish_with_sink`, `parse_rep_layout`, `parse_class_net_cache`, `read_content_block_header` and `internal_load_object` take `S: Trait + ?Sized` instead of `&mut dyn Trait`, so the pipeline monomorphizes over its sink; `&mut dyn Trait` callers still compile. New `ReplicationReader::into_stats` consumes the reader and returns `NetStats`. `RawBunchHeader.raw_close_reason: u8` sits beside the folded `close_reason`. |
| `vrf-container` | New `MAX_ENCODED_CHUNK_SIZE`, `decompress_replay_data_into` and `decompress_checkpoint_into` (reuse one plaintext buffer across chunks), `ReplayInfo.custom_versions`, `ReplayHeader.custom_versions` (`Vec<([u32; 4], i32)>`), `valorant_header_extension_raw` (bytes, 12.06+) and `valorant_header_extension` (text only when exactly one NUL-terminated string). Removed `ContainerError::UnregisteredCustomVersion`: match arms naming it must go. |
| `vrf-movement` | Opt-in `MovementWire`, `MovementMoveRaw` and `decode_movement_rpc_raw` keep the [raw movement inputs and flags](MOVEMENT_INPUTS.md). The ordinary `decode_movement_rpc` path is unchanged. Removed the dead `MovementUpdate`, `MovementError::UpdateIndexOutOfRange` and `MovementMove::mode_flags`. |
| `vrf-frame` | New `FrameMeta` (frame index, exact `timeSeconds`, level index, streaming levels), `DetailedPacket` and `walk_frames_detailed`; `walk_demo_frames` is a wrapper over the same walk. |

See [inspect](USAGE.md#inspect), [manifest additions](DATA.md#manifest-keys-added-in-090)
and the [changelog](../CHANGELOG.md) for output differences.

## Parquet writer limits

`TableWriter` converts up to 8,192 rows at a time. A smaller row-group size
also reduces that batch size. The writer tracks variable-width payload bytes
across batches in the open row group. `fields`, `checkpoint_fields` and
`checkpoint_net_guids` use 32 MiB. `actors`, `events`, `partials` and the
remaining checkpoint tables use 8 MiB. `movement` and `net_guids` have
row limits only. Each checkpoint ID counts once per
row, even when shared in memory. A row that would exceed the budget starts
a new group. A single oversized row occupies its own group and retains all
its bytes. This can change row-group boundaries for unusually large values.
These budgets exclude producer queues, encoder state and caller-owned data.

Callers of `Table::build_batch` choose their own batch size. Arrow's `Utf8`
and `Binary` columns use signed 32-bit offsets. The built-in tables return
`ExportError::Usage` when the data in one column exceeds this range. For a
dictionary column the limit applies to its distinct values.

The built-in field and actor tables, including their checkpoint versions,
use multiple Arrow dictionary columns. On Linux i686 the default encoder
can misalign 64-bit dictionary IDs in the embedded Arrow schema. PyArrow
then rejects the file on open. The writer uses the same schema messages
as x86_64 for those four schemas on targets with less than eight-byte
`i64` alignment. Other custom `Table` schemas still use the encoder in
`parquet`. PyArrow may reject their files on affected targets if the
custom schemas use multiple Arrow dictionaries.

## Additions after 0.9.0

### Migrate from v0.9.0 to v0.10.0

Pin the same revision for all path or Git dependencies. The tagged v0.9.0
and development builds can report the same version before tagging.
Re-export recordings for new typed cells and child rows. Preserve raw
parents and continue checking decode refusals. Output structs can grow
between source revisions. Prefer reader-produced values and `..` patterns,
especially for `wire::Observation` and gameplay ability payloads.

For a pass that feeds two builders, request their combined dependencies.
`MatchBuilder::WIRE_ROUTES` includes `TrackedRewards` and `RoundResults`.
A hand-written rewards-only list loses explicit eliminated-team evidence.

```rust
use vrfkit::{ReadOptions, gameplay::{InputTimeline, MatchBuilder}, wire::{Route, Routes}};

fn main() {
    let _options = ReadOptions::default()
        .with_wire_routes(MatchBuilder::WIRE_ROUTES)
        .with_additional_wire_routes(InputTimeline::WIRE_ROUTES);
    assert!(Route::all().eq(Route::SUPPORTED.iter().copied()));
    assert!(Routes::ALL.iter().eq(Route::all()));
    assert!(MatchBuilder::WIRE_ROUTES.contains(&Route::RoundResults));
}
```

Choose exact `PacketSchema::field` or alias-aware `field_by_key`
[when reading declarations](#callback-and-ownership-contract).
`CheckpointReader::at_or_after` and `in_window` use the checkpoint
header's `time1`. `FrameTimeRange` describes actual observed frame times.
A `CheckpointComparator` needs every callback with checkpoints enabled.
Use `ActorListHistory::read_path` for a pass that selects `Route::ActorList`.
Handle incomplete inputs and non-finite clocks before publishing.

Existing `ReplayReader` calls still compile. Check any code that constructs
records, matches enums or uses the lower-level crates directly. The examples
below use `vrf-schema` and `vrf-decode` as direct dependencies from the same
checkout, alongside `vrfkit`.

| Field | 0.9.0 | Now |
|---|---|---|
| `ActorRecord.class_path` | `Option<String>` | `Option<Arc<str>>` |
| `ActorRecord.archetype_path` | `Option<String>` | `Option<Arc<str>>` |
| `PartialRecord.checkpoint_id` | `Option<String>` | `Option<Arc<str>>` |
| `NetGuidRecord.path` (`vrfkit`, `vrf-export`), as in `ReplaySummary.net_guids` and `CheckpointSummary.net_guids` | `String` | `Arc<str>` |
| `vrf_schema::NetGuidEntry.path` | `&str` | `&Arc<str>` |
| `vrf_decode::FlattenedField.raw_bits` | `Vec<u8>` | `SmallVec<[u8; 16]>` |

```rust
pub fn paths_match(
    row: &vrfkit::NetGuidRecord,
    entry: vrf_schema::NetGuidEntry<'_>,
    wanted: &str,
) -> bool {
    let path: &str = entry.path;
    row.path.as_ref() == wanted && path == wanted
}

pub fn take_bytes(field: vrf_decode::FlattenedField) -> Vec<u8> {
    field.raw_bits.into_vec()
}
```

For optional shared paths, borrow with `as_deref()` and construct with
`Some(text.into())`. Borrow `raw_bits.as_slice()` to avoid allocation.
Use `row.path.to_string()` for an owned `String` and `field.raw_bits = bytes.into()`
to assign a `Vec<u8>`. Both decoder enums allow exhaustive matching. Update
any matches to account for the new variants.

```rust
use vrf_decode::{DecodeError, FieldType};

pub fn added_type(field_type: FieldType) -> bool {
    matches!(field_type, FieldType::UniqueNetIdRepl | FieldType::StationaryRepMovement { .. })
}

pub fn outside_stationary_layout(error: &DecodeError) -> bool {
    matches!(error, DecodeError::UnsupportedStationaryMovement)
}
```

`vrf_movement::RpcDecodeResult` adds `skipped_properties`,
`skipped_property_bits` and `fast_forward_flags`. Update literals or
destructure with `..` and use `RpcDecodeReport::requires_raw` to decide
when to retain raw data. `CHECKSUM_TYPES` grew from 466 to 720 entries
and `OVERLAY_TABLE` from 1,133 to 1,219. Accept slices instead of
requiring the previous array lengths.

`StationaryRepMovement { location }` accepts only the measured flags, absent
rotation axes and zero velocity; anything else is rejected with
`UnsupportedStationaryMovement`.

`structs::StructBlobError` gains `DuplicateIndex { index, context }` and
`DuplicateMember { name, handle, context }`: a struct blob that repeats an
element or a member is now an error where the later value used to win. Its
`UnsupportedHandle` variant is gone with the decoder that produced it.

These `vrf_decode` items had no caller in the workspace and were removed:

| Removed | Use instead |
|---|---|
| `apply_overlay`, `apply_overlay_with_handle`, `apply_overlay_with_checksum` | `resolve_overlay`, then `apply_overlay_resolved` |
| `resolve_field_type` | `resolve_field_type_with_checksum` with `None` as the checksum |
| `structs::decode_team_economy` | `structs::decode_team_economy_declared` with the group's declared names |
| `cnc::AbilitiesActivation`, `cnc::decode_abilities_and_buffs_inner` | `fastarray` or `gameplay_effects::decode` |
| `cnc::brute_force_function_count`, `cnc::BruteForceResult`, `cnc::MAX_BRUTE_FORCE_BITS` | nothing; with a known count, `cnc::decode_cnc_payload` or `cnc::decode_cnc_reader` |

Other removals include the unused little-endian helpers
`vrf_transform::helpers::{read_u32, read_u64, write_u32, write_u64}` and the
unconstructed `NetError` variants `MalformedPacket`, `PartialSequence` and
`PayloadOverrun`. Use the standard integer byte conversions and remove dead
match arms. Register declarations through `NetGuidCache` so its limits and
lookup tables stay in sync. `NetGuidCache::get_group_by_index_mut` and
`NetFieldExportGroup::merge_from` are gone. `SchemaLimits::with_max_lookup_rebuilds`
limits path spelling changes and index replacements to 256 per cache by
default. These declarations now update only the affected keys.
`with_max_guids` and `with_max_retained_string_bytes` limit live GUID entries
and text in each cache. `NetGuidCache::set_net_guid_path` now returns
`Result<(), SchemaError>` and `set_field_on_group` returns `Result<bool, SchemaError>`.
Propagate resource refusals with `?`. `Ok(false)` means a missing group or
slot. `retained_string_bytes()` exposes the logical text charge.
`set_net_guid_path` accepts `impl AsRef<str>`. For example, propagate
both setter errors and return whether the declared field was installed.

```rust
use vrf_schema::{NetFieldExport, NetGuidCache, SchemaError};

pub fn apply(cache: &mut NetGuidCache, guid: u32, path: &str,
             group: u32, field: NetFieldExport) -> Result<bool, SchemaError> {
    cache.set_net_guid_path(guid, path, None)?;
    let installed = cache.set_field_on_group(group, field)?;
    Ok(installed)
}
```

When merging overlay diagnostics, `OverlayErrorReport::merge_from` keeps
existing buckets. If the 4,096-bucket cap leaves room for only some new
buckets, it admits them in the incoming report's `top_n` order. Other
failures still count toward `overflow_errors()` and `total_errors()`.
For reproducible attribution, merge reports in the same order.

One struct-array walk emits at most 65,536 leaves and 16 MiB of combined
UTF-8 paths (`MAX_TOTAL_LEAVES` and `MAX_TOTAL_PATH_BYTES`). The first
excess stops emission and adds one to `ArrayDecodeStats::truncations`.
The walker continues checking framing and counts any further element,
field or depth limit violations separately. A new walk starts with both
budgets restored, including when reusing a `StructArrayDecoder`. Keep the
raw parent and check `is_clean()` before treating the leaves as complete.
The exporter publishes children of `MultiContents`, `LifeChangeEvents`
and `LifeChangeBySection` only after a clean walk. A framing error
leaves the raw parent intact. `fields_emitted` counts leaves produced by
the walker, including those the exporter later withholds. Leaves beyond
the output limits do not count. Sparse updates keep their wire indices.

For unique array keys, use `StructArrayDecoder::decode_unique` or
`decode_unique_object_ref_array` with the `array` feature. Both return
`None` when they encounter a repeated index within one array or a repeated
handle within one element. Check `is_clean()` even for `Some`. Framing
errors and per-level count or depth limits can hide duplicates. The
two output limits leave the remaining key checks in place.
The struct method uses exact framing with `None` for the schema and
accepts the optional zero trailer with a schema. Out-of-order updates
with distinct indices are valid. The exporter withholds ambiguous
children and counts one `array_leaf_decode_errors` refusal for a duplicate
in an otherwise clean walk. The single-object routes count repeated
indices with other preflight failures in `array.errors`. The existing
low-level walks continue to return repeated entries.

Use `StructArrayDecoder::decode_checked` with `Some(schema)` when projecting
members against live declarations. The supplied predicate sees an
`ArrayMember` for every encountered field before descent, including nested
containers. Return false for any unsupported declaration. The walk also
requires unique keys, exact byte storage, zero padding, minimal packed
headers and explicit terminators. With a schema only a nonempty array
with no updates may carry one extra zero byte. Pass `None` for a flat
array. This rejects every trailer and visits each member as a leaf.
A refusal or malformed window returns
`None`, even if some fields were already encountered. Keep the raw parent
and defer side effects until the walk succeeds. The existing salvage
methods retain their original behavior.

Existing callers can keep using the owning decoders and the row-at-a-time
writer. The lower-level alternatives below allow a caller to lend storage
or check values it has no reason to retain.

| Crate | Addition |
|---|---|
| `vrf-bitio` | `BitReader::read_minimal_int_packed` consumes a packed integer and returns `Ok(None)` for a redundant high group. A canonical zero returns `Ok(Some(0))`. Errors and cursor behavior match `read_int_packed`. |
| `vrf-bitio` | `BitReader::read_packed_field_header` returns a zero-based handle and payload width, or `None` at the terminator. The caller still checks the payload bounds. |
| `vrf-bitio` | `MAX_ARCHIVE_FSTRING_BYTES` bounds an archive string body at 1 MiB including any terminator. Container metadata, schema paths, streaming levels and channel names share this bound. Field-specific limits still apply. |
| `vrf-bitio` | `BitReader::validate_fstring(max_bytes)` checks and consumes the same UTF-8 or UTF-16 window as `read_fstring` without allocating. It is available with default features disabled. A trailing null is optional. `read_terminated_fstring` and `validate_terminated_fstring` require a null for every nonzero length. A missing null consumes the declared body and reports `InvalidString` at the length prefix. Both validators work without `alloc`. |
| `vrf-container` | `read_chunk_header(&mut reader, remaining)` checks the header and declared body against the remaining file extent, including the eight header bytes. It returns `None` at the end or the kind and size with the cursor at the payload. For ReplayData, pass that size to `read_replay_data` to get plaintext and the unused byte count. To reuse a buffer, call `read_replay_data_into(reader, size, compressed, encrypted, &mut out)`. It returns the same unused count and clears `out` on error. The existing `PreambleReadError` name still refers to the shared `ContainerReadError` type. |
| `vrf-decode` | `validate_field_reader(field_type, reader)` checks all remaining bits under the same rules as `decode_field` without returning a value. Pass a window limited to the declared field width. Error positions start at the supplied cursor. This function is available with default features disabled. |
| `vrf-decode` | The `array` feature exposes `StructArrayDecoder`. Consume the borrowed slice, check the walk counters, then call `trim` to bound retained storage. With `overlay`, `OverlayResolution::is_typed` reports whether a typed decode will be attempted. `validate_overlay_resolved` checks the next field from a copy of the bit reader and updates overlay statistics without returning the value. |
| `vrf-decode` | `cnc::decode_cnc_reader(reader, function_count)` walks the remaining ClassNetCache bits, including unaligned windows. Payload offsets start at the supplied cursor. A malformed or empty stream yields `None`. The slice API `decode_cnc_payload` still returns a `Vec` on success. |
| `vrf-decode` | With `effect`, `validate_effect_blob_reader(kind, reader)` checks every remaining bit in a borrowed window with the same error ordering as `decode_effect_blob_json`. Pass a sub-reader limited to the payload so byte padding stays outside the window. |
| `vrf-decode` | `resolve_field_type_with_checksum_hashed` is `resolve_field_type_with_checksum` with the group's `GroupHashState` passed in, so a caller resolving many leaves of one group hashes its path once. |
| `vrf-decode` | `StructArrayDecoder::decode_exact` (`array` feature) is the borrowing form of `decode_struct_array_exact`. `FlattenedField` and `OverlayResult` implement `Default`. |
| `vrf-schema` | `NetGuidCache::release_group_lookup_tables`, `release_guid_lookup_tables` and `release_lookup_tables` drop lookup indexes once a walk is over ([what each keeps](SCHEMA_LIMITS.md)). `set_net_guid_path` accepts any `AsRef<str>` path. |
| `vrf-net` | `stats::MAX_DIAGNOSTIC_PATH_BYTES` (8 MiB) names the byte budget for actor and archetype paths in the diagnostic event log. |
| `vrf-export` | `TableWriter::push_buffer` consumes the rows of a mutable vector in order, leaving its allocation available to the caller on success. It preserves the batch and byte limits of `push_batch`. |
| `vrf-schema`, `vrf-frame` | [Field declaration observers](#field-declaration-chronology). Existing walks can continue without callbacks for field declarations. |
| `vrf-decode` | `gameplay_effects::decode(raw, bit_count, Window::Body)` takes one complete handle-1 delta. Use `Window::ClassNetCache` for a window that includes the CNC handle and length. Select by [source route](GAS_AND_PATCHVOLUME_INVESTIGATION.md) before reading. |
| `vrf-decode` | `input_event::decode(raw, bit_count, branch)` reads a complete [input parameter](INPUT_EVENTS.md). Supply the full `++Ares-Core+release-...` branch because item index bits moved. The caller checks parameter and player identities. |
| `vrf-decode` | `unique_net_id::decode(raw, bit_count)` returns a borrowed `RiotUniqueNetId` for the measured PlayerState form. `Debug` redacts the identifier. `subject()` exposes sensitive data. Keep it private. |
| `vrf-decode` | `connection_status::decode(raw, bit_count, parent)` returns one `Delta` for a verified `AllPlayersObfuscatedPlayerInformation` declaration. Supply the zero-based parent handle. For the larger [array layouts](DATA.md#raw-arrays-with-separate-readers), use `decode_with_roster` or `decode_with_observer` with the full build and independently verified `RiotUniqueNetId` values. Each `Change` preserves the slot index and omitted members. `Subject::as_str()` is sensitive and `Debug` redacts it. |
| `vrf-decode` | `damage_assists::decode(raw, bit_count, branch, route)` reads one complete `AssistsList` parameter in wire order. Select `Route::Point` or `Route::Base` using the damage call declaration. The full replay build distinguishes an omitted field from an explicit null and an equippable instance from a class. Resolve player states and tag indices in the original population. |
| `vrf-decode` | `cellular_patch::decode(&params, branch, route)` reads an ordered [node grid RPC](CELLULAR_PATCHES.md#reading-a-grid), including its bounds, per-node heights, normals, distances, flags and explicit invalid form. |
| `vrf-decode` | `reset_pose::decode(build, windows)` takes `[(&[u8], u32); 4]` in the order `ShooterCharacter`, `249`, `Translation`, `Scale3D`. It returns a [yaw-only reset pose](LIVES.md#read-a-reset-pose). Check the game-state function, declarations and body history separately. |
| `vrf-decode` | `temporary_death::decode(raw, bit_count, build, route)` returns changed sections from a complete [temporary-death](LIVES.md#separate-temporary-deaths-from-kills) `LifeChangeEvents` window. Use `Route::Base` or `Route::Point` on the measured full branch. Resolve section references in the same replay. |
| `vrf-container` | `validate_known_event(&EventChunk, EventValidation) -> Result<EventPayload, EventValidationError>`, with `EventValidation::{Layout, Strict}` and the `#[non_exhaustive]` `EventValidationError::{PayloadSize, TrailingBytes, UnknownGroup, Layout, Time}`. `Layout` is the check the export's `events` table counts; `Strict` adds exact payload size, no trailing bytes and a NUL-terminated enum name. |
| `vrfkit` | [Connection histories](GAMEPLAY_API.md#connection-history) via `gameplay::connections::read_path` or `connections::Builder`. Preserves sparse member origins, every controller assignment and conflicts between views. |
| `vrfkit` | [Cast statistics and healing](GAMEPLAY_API.md#cast-statistics-and-healing) via `gameplay::abilities::read_path`, `abilities::Builder` or `abilities::read_checkpoint`. Includes per-member source rows, sparse updates, repeated casts and explicit reasons for unmatched comparisons. |
| `vrfkit` | [Cast locations and effect contexts](GAMEPLAY_API.md#cast-locations-and-effect-contexts) via `gameplay::abilities::contexts::read_path` or `contexts::Builder`. Compares the final positions and the full write history, retaining competing casts and earlier inventory evidence. |
| `vrfkit` | [Target registrations](GAMEPLAY_API.md#target-registrations) via `gameplay::targets::read_path` or `targets::Builder`. Looks up reusable bytes by main packet and checks independent snapshots against actor lifetimes. |
| `vrfkit` | [Main-stream gameplay](GAMEPLAY_API.md#read-a-match) via `gameplay::read_path`, `MatchBuilder` or `RosterBuilder`. Includes a reconnect roster, team reports, two round clocks, Spike events, [custody](GAMEPLAY_API.md#spike-custody), rewards and a death ledger with independent KillData evidence. Available without default features. |
| `vrfkit` | `vrfkit::gameplay::{damage_events, round_result_events, team_economy_events, kill_events, round_info_events}` and their item types (`Projection<T>`, `RecordProvenance`, `DamageEvent`, `DamageKind`, `LifeChange`, `RoundResultEvent`, `TeamResult`, `TeamEconomyEvent`, `KillEvent`, `RoundInfoEvent`); see [GAMEPLAY_API.md](GAMEPLAY_API.md#typed-record-projections). `native_event` now delegates to `validate_known_event(.., Strict)` and returns the same results as before. |
