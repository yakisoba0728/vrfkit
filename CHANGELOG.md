# Changelog

## [Unreleased]

**Planned for v0.10.0**

Build from source for these changes. The tagged 0.9.0 CLI and the current
checkout report the same version. Record the source revision, re-export to
populate new typed cells and child rows, and check any Rust code that
constructs records or matches enums. The Rust export keeps its Parquet
columns. Python match reports append confirmed-result fields while
preserving the v1 prefixes.

### CLI and Rust API

- [Native viewer conversion](docs/USAGE.md#vrfview) writes a redacted
  v1 JSON bundle or a single gzip member. Sampling defaults to 12 Hz,
  accepts 0 for distinct timestamps and supports rates through 1000 Hz.
  Default builds expose six commands. Core-only builds omit both
  `export` and `vrfview` from help.
- Redacted inspection, gameplay JSON and viewer failures suppress input
  paths and surplus arguments. The plain gameplay summary labels players
  with a resolved team separately from the JSON pair counts.
- `vrfkit gameplay match.vrf --json` produces a main-stream match summary
  without an export. It omits account IDs and player names and reports
  coverage, rounds, teams, spike custody, deaths and rewards. The
  [gameplay API](docs/GAMEPLAY_API.md) also exposes histories for inputs,
  economy, connections, abilities, effects, targets and health.
- [`CheckpointReader`](docs/RUST_API.md#direct-checkpoint-reads) indexes
  snapshots for direct reads. `ReadOptions` can select individual wire
  routes, all 55 reader routes, raw movement inputs or movement counts
  without sample rows. Use `Route::all()` or `Route::SUPPORTED` in place of
  deprecated `Route::ALL` (31). `MatchBuilder::WIRE_ROUTES` requests
  rewards and round results. `PacketSchema::field` requires an exact path,
  while `field_by_key` supports aliases. Checkpoint comparisons and actor
  lists expose snapshot differences and observed frame ranges.
- `inspect --redact-identifiers` also removes the session GUID and timestamp
  ticks. Terminal output escapes control characters. Path options reject
  missing or empty values. `--` ends option parsing.
- The exporter checks a nonempty destination for an existing export
  manifest. It syncs tables and the manifest, preserves Unix directory
  permissions and retries transient Windows rename failures. See
  [recovery after an interrupted export](docs/USAGE.md#if-an-export-is-interrupted).
- **Source compatibility.** The optional actor class and archetype paths
  and partial checkpoint ID share `Arc<str>`. `NetGuidRecord.path` uses `Arc<str>`,
  `NetGuidEntry.path` borrows that type and `FlattenedField.raw_bits` uses
  `SmallVec<[u8; 16]>`. `FieldType` gained `UniqueNetIdRepl` and
  `StationaryRepMovement`. `DecodeError` gained `UnsupportedStationaryMovement`.
  Cache setters are fallible and movement RPC results add three fields.
  Several low-level helpers and error variants were removed. See the
  [migration table](docs/RUST_API.md#additions-after-090) for replacements.

### Parser and typed output

- The [18 measured array routes](docs/DATA.md#structured-array-children)
  include six additions since the tag, covering spotted characters,
  effect locations, actor lists, authorized playspaces, attached children
  and attachment assets. The reader accepts more projectile and Swiftplay
  layouts. Ambiguous or incomplete arrays keep the parent and withhold
  children. Both passes report route counts and leaf refusals.
- Added typed inventory, personalization, movement, component, armor and
  effect fields. The checksum table covers 720 mappings and scoped
  evidence covers 237 identities. Some `value_str` cells now carry account
  identifiers. Keep exports private. See [typing evidence](docs/DATA.md#typing-and-array-evidence-after-090).
- Shared [Event validation](docs/USAGE.md#eventsparquet) checks the known
  layout for exports and adds framing and terminator checks for gameplay.
  Actor lifetime and partial-reassembly fixes preserve the completing
  fragment, handle failed reopens and reject truncated controller indices.
- The parser bounds decompression depth, pending network data, path text,
  Arrow offsets and [schema growth](docs/SCHEMA_LIMITS.md). It rejects
  conflicting checkpoint aliases and limits lookup rebuilds. The summary
  reports movement properties skipped and fast-forward flags.

### Analysis and verification

- [Match reports](docs/USAGE.md#tactical-engagements-and-match-reports)
  separate round starts, awards and unknown outcomes. Use
  `confirmed_played_rounds` and `confirmed_teams` for completed results.
- The release guard audits tracked files, the registry inventory and
  vendored notices. Binary notices include the `simd-adler32` MIT text.
  The Windows package consumer checks help, redaction and viewer output
  on a pinned public fixture. [Linux packaging](docs/USAGE.md#optional-linux-packaging)
  is available locally as tar.gz or ZIP. Published binaries remain Windows x64.
- [Tactical reports](docs/USAGE.md#tactical-engagements-and-match-reports)
  join damage, alerts, deaths, assists and round evidence. Reports include
  opening pairs, trade windows, retake denominators and observations at
  plant. Separate tools check sparse round penalty lists and checkpoint
  respawn counts.
- New [analysis helpers](docs/USAGE.md#analysis-helpers) cover combat,
  lives, resources, effects, input, movement and connections. The
  [preserved-window readers](docs/RECOVERED_RPCS.md) analyze raw calls
  without changing the original unresolved counters.
- Spike and defuse reports respect actor lifetimes, clears and ambiguous
  sites. Reward comparisons handle both serialization orders at the same
  timestamp. Readers check checkpoint scope, declaration keys, typed/raw
  agreement, complete arrays and unambiguous Parquet projections.
- `to_valplay_bundle.py` streams complete packets and keeps schema version 2.
  Shared report writers stage output and check destinations. The bundle
  publisher rechecks source files before replacement.
- `verify_build_corpus.py` checks the printed oracle rate, reuses one
  manifest snapshot per export and supports `--executor process`.
  Corpus checks distinguish missing evidence from successful comparisons.
  `benchmark_resources.py` supports `--low-resource`.
- Optimizations include the bit reader, Mermaid decompression, Arrow
  column construction, validation and bounded Python scans. The
  [measurements](docs/PERFORMANCE_NOTES.md) identify each workload and
  reference revision.

### Documentation

- Updated the reader, CLI, column reference and build evidence. Consolidated
  the historical plans and reviews into the [current guides](docs/README.md).

## [0.9.0] - 2026-12-18

This release changed `FieldRecord.value` and several wire types. The CLI gained
`inspect --json` and order-independent arguments. Sixteen more fields and three
more array routes are typed on every build that carries them. See the
[Rust migration guide](docs/RUST_API.md#migrating-from-082-to-090),
[new output columns and manifest keys](docs/DATA.md#export-changes-in-090)
and [performance measurements](docs/PERFORMANCE_NOTES.md#090-performance-and-peak-rss-pass).

### Security & Reliability

- Cap every chunk body a file reader buffers at `MAX_ENCODED_CHUNK_SIZE`
  (256 MiB) with a fallible reservation, refuse Oodle input too short or
  mis-framed for its declared output before sizing it, and catch codec panics in
  the component-class scanner.
- Read non-hardcoded channel FNames as `FString` + `i32`, and count a short
  net-player-index byte as a bunch-header failure.
- Normalize a trailing-dot export destination (`out/.`) that failed after a full
  decode on Unix.
- The CLI accepts the replay path and options in any order, `--name=value` and
  `--` to end options. A replay path starting with `-` is now parsed as an
  option unless preceded by `--` or `./` (for example `vrfkit inspect -- -x.vrf`
  or `vrfkit inspect ./-x.vrf`).

### Performance & memory

On the 13.01 reference replay, median wall time fell by 3.4% for `validate`,
3.9% for `export` and 4.0% for `export --checkpoints` compared with `v0.8.2`.
Peak RSS fell by 6.6% for `export`, 8.4% with `--checkpoints` and 24.8%
with both `--checkpoints` and `--low-resource`.

- Fuse overlay resolution into `FieldPlan`/`ParamPlan` (one memo lookup per
  field row), monomorphize the replication pipeline over its sink, use dense
  channel tables and a one-lookup reliable sequence, and build dictionary columns
  with an inline Fx-hashed dictionary.
- Keep decompression output lazily resident, release the main pass before a
  serial snapshot pass in `--low-resource`, and shrink writer queues.
- Python: `tools/export_jsonl.py` 19.29 -> 7.79 s (-59.6%) and
  `to_valplay_bundle.py` peak RSS 1,325 -> 473 MB (-64.3%) on a 61 MB 13.11
  export; the lightweight extractors drop 48--67% (for example
  `extract_player_effects.py` 587 -> 197 MB). Outputs match, apart from
  implementation hashes embedded in provenance sections.
- Parquet and manifest output of the performance commits was byte-identical to
  `v0.8.2` on ten corpus specs; the typed fields and routes below change output
  by design.

### Rust API (breaking; see the [migration notes](docs/RUST_API.md#migrating-from-082-to-090))

- `vrf-export`: `FieldRecord` stores its typed value as one `FieldValue` enum
  (record <= 128 bytes) with `value_i64()`/`value_f64()`/`value_bool()`/`value_str()`
  getters; the six path columns of `CheckpointBlockRecord` are
  `Option<Arc<str>>` shared with `NetGuidCache`.
- `vrf-container`: `decompress_replay_data_into`/`decompress_checkpoint_into`,
  `ReplayHeader.custom_versions`, `valorant_header_extension(_raw)`; removed
  `ContainerError::UnregisteredCustomVersion`.
- `vrf-net`: replication entry points are generic over `S: Trait + ?Sized`;
  `ReplicationReader::into_stats`; `RawBunchHeader.raw_close_reason`.
- `vrf-movement`: `MovementWire`/`MovementMoveRaw`/`decode_movement_rpc_raw`;
  removed `MovementUpdate`, `MovementError::UpdateIndexOutOfRange` and
  `MovementMove::mode_flags`.
- `vrf-frame`: `FrameMeta`, `DetailedPacket`, `walk_frames_detailed`.

### Output

- `vrfkit inspect --json` prints the header, custom versions and chunk list as
  one JSON document; `--redact-identifiers` nulls `friendly_name`.
- New manifest keys: `header_network_version`, `engine_network_protocol_version`,
  `custom_version_count`, `info_custom_version_count`,
  `valorant_header_extension`.
- Sixteen newly typed fields (the `DamageableComponent` `DamageIconOverride` and
  section life-change members, `ServerFrameTimeMs`, `NumCollisions`,
  `AuthInitialRandomSeed`, `ReplayRecordOneShotEffect`, `bCanBeExploited`,
  `OwnerActor`/`AvatarActor`, `AresInventory.ItemSlots`), each with zero decode
  errors on every build that carries it ([list](docs/DATA.md#newly-typed-fields)).
- Three property-array routes (`SpawnedAttributes`, `AuthUsingCharacters`,
  `VisibleCharacterOverrides`) emit child rows per build where verified, with
  `route_children_*` counters in the summary and manifest
  ([routes](docs/DATA.md#structured-array-routes)).

### Tools

- New streaming extractors: `extract_economy.py`, `extract_ability_stats.py`,
  `extract_player_profiles.py`.
- `extract_rounds.py` names the plant site from the `BombDestination` actor and
  adds plant position, planter, defuser, half-defuse, plant-attempt,
  defuse-tap, ceremony and ultimate columns; `extract_damage_events.py`
  resolves ability weapons and adds damage type, kill credit, zoom and focus
  mode; `extract_active_effects.py` writes `actor_net_guid` as `int64`;
  `extract_ground_volumes.py` and `extract_fastarray_observations.py` accept
  13.08--china-13.11 where their windows decode exactly.
- Fixes: `round_rewards` null child, `replay_timeline` bookmark names,
  `check_metrics_baseline.py --baseline`, `check_entry_survival.py` regional
  `--compare`, `check_docs.py` recursive scan.

### Documentation

- Archived nine point-in-time documents. The current [index](docs/README.md)
  points to the consolidated evidence and migration notes.
- `README.md` and `docs/USAGE.md` were condensed and refreshed for 0.9.0.
- `tools/check_docs.py` now always runs its mojibake check (Hangul or U+FFFD in a
  checked doc); `--check-mojibake` is accepted and does nothing extra. One
  mis-decoded `[0,1]^2` in `docs/USAGE.md` was repaired.
- Suite sizes: 1003 Rust tests (Windows), 1002 (non-Windows) and 1623 Python tests.

## 0.8.2

### Performance

All optimizations keep **100% byte-identical** Parquet output across all six
main and seven checkpoint tables, with zero `unsafe` code and zero new
dependencies. On the reference 13.01 replay (paired medians vs
`v0.8.1`), `validate` runs 15.0% faster (635.8 ms -> 540.3 ms), `export` runs
12.6% faster (773.4 ms -> 675.9 ms), and `export --checkpoints` runs 13.4%
faster (793.2 ms -> 687.3 ms), with matching 11.7-12.1% gains on 11.06, 13.11,
and China 13.11 replays. See [performance notes](docs/PERFORMANCE_NOTES.md#tier-1-hot-path-pass-and-rejected-experiments-082)
for methods, CPU/RSS metrics, and measured-rejected experiments.

- Cache per-handle `FieldPlan` and `ParamPlan` metadata in `FieldNameMemo`
  (pooled names, `GroupHashState`, RPC parameter group paths, and `#[repr(u8)]`
  route classification) with a last-key fast path.
- Refine `BlockPathMemo` by including the channel archetype in `BlockKey`,
  splitting `NetGuidCache` into insert vs mutate generations (73.8% -> 84.2%
  hit rate, 6,634 -> 155 whole-memo clears on the reference replay), and caching
  `GroupHashState` in `Resolution`.
- Resolve `ArrayRoutePlan` once per replay and lend `&mut ExportStats` across
  packets instead of resetting and swapping per packet.
- Add a 64-bit register fast path to `BitReader::read_int_packed` (>=40 bits
  remaining), shifted last-word load in `load_u64_padded`, in-place
  `parse_bunch_header` fill, targeted movement/bit-copy inlining, compile-time
  adjacent S-box fusion on 11.06 and 13.08, and a 32-entry stream-failure
  formatting cap.
- Speed up `tools/export_jsonl.py` by 28.3% on the reference `fields.parquet`
  (27.75 s -> 19.91 s, SHA-256 identical) via batched `column.to_pylist()`, and
  throttle `progress.json` rewrites in `tools/verify_build_corpus.py`.

### Security & Reliability

- Replace O(n^2) `try_reserve_exact` with amortized `try_reserve` during
  partial-bunch reassembly (`vrf-net`), eliminating multi-fragment CPU DoS.
- Add an 8 MiB `retained_bytes` budget to `CheckpointBlocksTable`, cap
  `OverlayErrorReport` distinct buckets at 4,096 with explicit
  `quality.overlay_errors_unattributed` manifest accounting and unconditional
  error-report printing, cap Header chunks at 16 MiB with incremental reads,
  cap aggregate struct-array leaves (65,536) and CNC brute-force bits
  (16 Mibit), bound `copy_raw_bits` preallocation, and bound `.utoc` block size
  and directory-index path bytes in `extract-component-classes`.
- Abort a concurrent checkpoint worker immediately when the main pass fails or
  panics (`AbortOnDrop`), handle non-UTF-8 CLI arguments cleanly (exit 2),
  sort `drain_unfinished` partials deterministically by channel index, replace
  `unreachable!` on `#[non_exhaustive] SchemaError` with `NetError::Schema`,
  and re-export `vrf_decode::OverlayResult`.
- Pin `NestedArrayLayout` (`Legacy` / `Release1310`) and header layout rules
  across all 29 registered builds with parity tests.
- Move `vrfkit inspect` and `vrfkit diag` onto chunk-buffered `FileInput`
  streaming and wrap `diag` checkpoint errors with `CliError::Checkpoint` /
  `CliError::CheckpointSchema`.

### Tooling, CI & Documentation

- Add measured private corpus baselines `tools/baselines/build_1311.json` (49
  replays) and `tools/baselines/build_china_1311.json` (5 replays) with schema
  parity checks.
- Add Windows `GetProcessTimes` and `K32GetProcessMemoryInfo` CPU and peak
  working-set telemetry to `tools/benchmark_resources.py`.
- Support regional `release-china-*` builds in `tools/analyze_raw_properties.py`
  and `tools/check_entry_survival.py` (`--region {global,china}`), add `--out`
  and `--help` to `tools/compare_with_csharp.py`, enforce owned Parquet readers
  via a new AST test (`test_parquet_reader_ownership.py`), and expand Python
  test coverage to 1,416 tests.
- Run full `check_docs.py` on `linux-rust`, add Windows download retries in CI,
  require tagged releases in `release.yml` to be ancestors of `origin/main`,
  add a task-oriented [`docs/README.md`](docs/README.md) index, and polish
  `README.md`, `CONTRIBUTING.md`, and core guides.

## 0.8.1

### Added

- Support China VALORANT 13.11 replays (`++Ares-Core+release-china-13.11`),
  including the payload transform and six published test cases from upstream
  [ValorantReplayParser PR #26](https://github.com/michel-giehl/ValorantReplayParser/pull/26)
  (`c125de3`), eleven independent staging boundary vectors, all nine measured
  structured-array routes, and the 13.10+ damage/CombatReport layout.
  See [China 13.11 verification](docs/BUILD_VERIFICATION.md#china-1311) for
  the 5/5 strict replay audit results.
- Extend `verify_build_corpus.py`, `extract_kill_observations.py`,
  `extract_section_observations.py`, and `check_docs.py` to recognize
  regional `release-china-*` builds.

## 0.8.0

### Highlights

- Support global VALORANT 13.11 replays, including nine measured array
  routes. Keep the parent payloads and emit child rows for supported
  layouts. See [verification results](docs/BUILD_VERIFICATION.md#1311-integration-run)
  for the two checkpoint GUID spelling differences in the 49-replay run.
- Add `export --low-resource`, `--progress` and `--cancel-file <path>`.
  The single-threaded mode trades throughput for lower CPU and memory use.
  Cancellation preserves previously published output.
- Add [incremental folder exports and replay timelines](docs/USAGE.md#incremental-folders-and-replay-timelines).
  These Python tools run from a source checkout. The Windows ZIP ships the CLI.
- Decode seven interaction fields and zoom level, cache field names and
  overlay lookups, and restore scoped decoding on six ceremony classes.
  Regenerate earlier exports to pick up the additional typed values.
- Correct damage, blind, reward, purchase and spike ownership observations.
  Reduce peak memory in match extraction and Valplay bundle conversion,
  and guard existing tables and baselines against output path collisions.

### Breaking changes

CLI options that take paths reject another option of the same command
in place of the value. Use `--out ./--progress` for a directory literally
named `--progress`.

Rust API: `vrf_net::stats::NetStats::rpc_payloads_lost` returns
`Option<u64>`, `None` when more unresolved RPC payloads were preserved than
RPC streams failed. It used to saturate to 0 there. `validate` and the export
summary print that case as `?` (`RPC payload lost:`, `Content failures:` and
`Checkpoint loss:`), and `lost_content_blocks` (manifest
`content_blocks_lost`) adds the excess as loss instead of netting it to 0.
Handle `Some(0)` as zero loss and `None` as inconsistent counters.
Summary consumers must accept `?` in the affected count fields.

## 0.7.0

0.7.0 is a minor bump for one source-breaking Rust API change. `vrfkit export`
writes the same Parquet tables, manifest and summary counters as 0.6.0.

### Breaking changes

Rust API (source-breaking for downstream exhaustive matches; CLI arguments
and output schemas are unchanged):

- `vrf_bitio::BitError` and `vrf_net::stats::SkipReason` are
  `#[non_exhaustive]`; a `match` outside their crate needs a wildcard arm.
  Inside the workspace that arm is loud, not silent: a `BitError` with no
  case in `DecodeErrorKind::from_bit_error` is counted as the new
  `DecodeErrorKind::Unclassified`, and a `SkipReason` the `validate` skip
  breakdown does not know is tallied on a new `Unclassified:` row, printed
  with zeros like the others. The decode error report's kind column widens
  to fit `Unclassified`.

### Fixed

- `-V` and `--version` are also recognised after a subcommand, wherever
  `-h`/`--help` already were (`vrfkit diag replay.vrf -V`). A valued
  option's value is still a value: `--out -V` names a directory, and a
  replay literally named `-V` is reached as `./-V`.
- The corrupt-archive tests assert the property that matters, a clean
  `ContainerError::OodleDecompression` and a CLI exit of 1 without a panic
  report, rather than the `decoder panicked: ` wording, so an oozextract
  release that returns `Err` instead of panicking on the same stream does not
  fail them. The panic boundary is tested on its own against a closure that
  always panics.
- The committed 13.01 export and checkpoint baselines
  (`tools/baselines/*_02d4d478.json`) were remeasured with the 0.6.0 decoder,
  so `check_export_baseline.py` compares current output again. Every Parquet
  file and every carried-over counter is unchanged; the tail/trailer keys are
  replaced by the native component counters, and the FocusProjectiles counters
  are pinned as measured zeros. The schema validator no longer accepts the
  archived key set.
- `check_export_baseline.py` and `check_baseline_schemas.py` also refuse a
  baseline whose checkpoint counters alone carry obsolete tail/trailer keys.

## 0.6.0

0.6.0 changes what `vrfkit export` writes to the manifest and summary, so it
is a minor version bump. It also turns the `vrfkit` crate into a library with
a public Rust reader API. The changes below cover the
[Reader contract](docs/RUST_API.md), [counter migration](docs/NATIVE_MOVEMENT_COMPONENTS.md#counter-and-source-api-migration)
and publication behavior.

The Windows CLI is still the only packaged distribution. Rust consumers pin a
source revision such as the `v0.6.0` tag; the Python tools are source-only.
Nothing is published to crates.io or PyPI. No speed, CPU, memory or
throughput improvement is claimed for this release.

### Breaking changes

Export output (manifest keys and summary lines):

- Native movement components: the eight movement tail/trailer counters are
  removed and nine `movement_component_*` counters are added, in the main
  and checkpoint `sink` blocks. The summary's tail/trailer lines are replaced
  by `Movement components:`, `Component envelopes:` and `Component headers:`
  (and their `Checkpoint` twins). Old values cannot be converted into the new
  counts. See
  [native movement components](docs/NATIVE_MOVEMENT_COMPONENTS.md#counter-and-source-api-migration).
- New required `sink` keys, main and checkpoint, present at zero:
  `route_children_focus_projectiles`, `focus_projectiles_empty_trailers` and
  `focus_projectiles_declaration_refusals`. The `Route children:` line gains
  a final `N focus projectiles` item, and new lines
  `FocusProjectiles trailers: N empty deltas` and
  `FocusProjectiles refused: N parent updates with a mismatched declaration`
  (plus `Checkpoint` twins) are printed.
- New manifest `net` key `partial_payload_overrun`; the `Partial causes:` and
  `Checkpoint causes:` lines gain an `N payload overrun` item after
  `unaligned`. The raw-partial reason strings include `payload_overrun`.
- A container or frame failure inside a checkpoint is reported as
  `checkpoint <id>: <error>` (`checkpoint #<index>: <error>` before the id is
  read). Main-stream failures keep their bare text.
- Strict baseline validators require the new keys; an archived baseline from
  an earlier executable fails the current harness.

Rust API:

- `NetStats`, `Preamble`, `CheckpointTables` and `CheckpointIdentity` are
  `#[non_exhaustive]`. Start `NetStats` from `default()` and assign fields;
  build `CheckpointIdentity` with `CheckpointIdentity::new`.
- `ContainerError`, `FrameError` and `SchemaError` are `#[non_exhaustive]`;
  exhaustive matches need a wildcard. `EventChunk`, `ReplayInfo`,
  `ReplayHeader`, `ReplayVersion`, `OverlayErrorRow`, `DecodeErrorKind`,
  `DiagnosticEvent`, `BunchFlagSnapshot` and `ContentBlockHeaderSnapshot` are
  `#[non_exhaustive]` read-only results; build an `EventChunk` with
  `vrf_container::parse_event_chunk`.
- `vrf_net::error::PartialSequenceKind` and
  `vrf_net::pipeline::PartialPayloadReason` add `PayloadOverrun`;
  `NetStats` adds `partial_payload_overrun`.
- `RpcDecodeResult` drops its eight tail/trailer fields for nine component
  fields, and `MovementError` adds six variants.
- The new `vrfkit` library types `ReplayError`, `ReadOptions`, `SchemaLimits`
  and `ValidationVerdict` are `#[non_exhaustive]`. Code written against a
  pre-release source revision of this API must match `ReplayError` with a
  wildcard, handle `ReplayError::UnsupportedBranch { branch, message }`
  (previously `Usage`, same text) and
  `ReplayError::Checkpoint { checkpoint_index, checkpoint_id, error }`, and
  build options with `default()` plus `with_checkpoints`,
  `with_schema_limits`, `with_max_groups` and `with_max_field_slots`
  instead of struct literals.

### Added

- `vrfkit` library: `ReplayReader` streams borrowed main-stream records and
  native Event payloads through callbacks without writing Parquet. With
  `default-features = false` it has no Arrow, Parquet or Zstd dependency. See
  [Rust API](docs/RUST_API.md).
- Optional checkpoint callbacks (`ReadOptions::default().with_checkpoints(true)`)
  with separate snapshot state and summaries; existing calls still skip
  snapshots.
- `ReplayReader::read_bounded` for finite nonseekable `Read` input with a
  required encoded-byte cap.
- Configurable schema budgets (`SchemaLimits`) that refuse excess group and
  field-slot declarations before allocating; see
  [schema limits](docs/SCHEMA_LIMITS.md).
- Optional gameplay projections (`native_event`, `round_phase_event`) and
  `MainIdentityTimeline` for body identity and movement association, with
  explicit null, unresolved and ambiguous outcomes; see
  [Gameplay API](docs/GAMEPLAY_API.md).
- Movement provenance through the Reader, and
  `tools/compare_movement_provenance.py` for comparing it with the reference
  parser; see [movement comparison](docs/MOVEMENT_COMPARISON.md).
- `validate` and `export` read replay chunks from the file instead of holding
  the whole replay; `export --checkpoints` uses its own checkpoint cursor. See
  [CLI input](docs/CLI_INPUT_STREAMING.md).
- The 12.05 `Clay_PC_C.FocusProjectiles` array route: exact child rows before
  the unchanged raw parent, on that build only; see
  [the original measurement](docs/LEGACY_BUILD_SUPPORT.md#focusprojectiles-evidence).
- `tools/export_jsonl.py`: selected Parquet columns to schema-described JSONL;
  see [JSONL](docs/JSONL.md).
- `tools/benchmark_resources.py`: paired export comparisons with CPU, RSS and
  output-equality gates; see [resource benchmarks](docs/RESOURCE_BENCHMARKS.md).
- `vrfkit --help`/`-h` (also after any subcommand) and `vrfkit --version`/`-V`,
  both exit 0. `vrfkit <subcommand> --help` used to read `--help` as the
  replay path.
- I/O errors name the path: `I/O error: <path>: <OS message>` for the input
  replay (CLI and `ReplayReader::read_path*`), the `diag --json` output and
  export staging/table files, and `<path>: is a directory, not a replay file`
  for a directory given as the replay. For `ReplayReader::read_path*` the
  `io::ErrorKind` of `NotFound` and `PermissionDenied` is kept, but the OS
  code is on the error's `source()` (the outer `raw_os_error()` is `None`),
  and a directory reports `IsADirectory` (on Windows it was
  `PermissionDenied`).
- `validate` prints `=== Stream failures (0 shown) ===` and
  `=== Diagnostic Events (0 total) ===` when those sections are empty, so
  `--diagnostics` with nothing retained is visible.

### Fixed

- `export` refuses an output directory that contains the input replay, also
  when the replay is named like an export table, before staging.
- A failed Windows replacement of the `diag --json` report keeps the previous
  report; the delete-before-rename step is gone.
- A malformed repeated shooter GUID clears the current movement identity;
  earlier valid rows and the complete raw RPC are kept.
- Resolved checkpoint GUID paths are bounded to 256 MiB per archive before
  indexed-string copying, observer delivery and cache insertion.
- A short buffer passed to `PartialBunchAccumulator::add_fragment` sets
  `has_partial_error` and returns the previous assembly in `displaced`.
  Handle `PayloadOverrun` explicitly. Packet bit lengths use checked wide
  arithmetic.
- The native movement decoder validates component envelopes and keeps
  unsupported component bodies as raw RPCs instead of reading them as
  tail/trailer bits.
- 12.05 `FocusProjectiles` parents refused for a parent-handle or
  member-declaration mismatch are counted
  (`focus_projectiles_declaration_refusals`) instead of leaving no trace.
- `MainIdentityTimeline` reports a body whose only declaration sits on an
  ended PlayerState lifetime as `IdentityUnresolved::Lifecycle`, not
  `NoReference`.
- `MovementProvenance::source` is `None` for a negative packet ID instead of
  a wrapped `u32` packet number.
- Partial payload overruns are classified (`partial_payload_overrun`) instead
  of counting as unclassified.
- Corrupt compressed data is reported as an error instead of a panic. The
  Oodle decoder (oozextract) panics on some malformed streams; a single
  flipped byte in a compressed chunk made `validate`, `diag`, `export` and
  the Reader exit 101. The panic is now caught and returned as
  `ContainerError::OodleDecompression("decoder panicked: ...")`
  (`ReadError::Replay`, wrapped in `ReplayError::Checkpoint` inside a
  snapshot); the CLI exits 1 without a panic report.
- `export --out .` (or `..`, or a root) is refused with the actual rule: the
  destination must end in a directory name, because the export is staged in a
  sibling named after it. It was described as "not a filesystem root".

### Tools and CI

- `compare_movement_provenance.py` exits 2 with an `error` report for a
  truncated or corrupt gzip input, and replaces any previous report with an
  `error` report before reading input, so a failed run never leaves an
  earlier `pass` behind.
- `validate_type_evidence.py` reports carry `report` and `status`
  (`pass`/`fail`). `--output` holds `incomplete` or `error` after a run that
  did not finish, and an existing `--output` that is not one of its reports
  is refused (exit 2) instead of replaced, as is the specification, the tool
  itself, a `.parquet` file or a `manifest.json`. A missing export root or an
  unreadable or malformed specification is one `error:` line and exit 2
  instead of a traceback, and still leaves an `error` report at `--output`.
- `package_release.py` refuses a tag that does not name the Cargo workspace
  version, and a new `version` command prints that version. Untagged CI runs
  package as `v<version>+ci.<commit>`.
- CI runs Linux MSRV tests and public-replay validation through a reusable
  `ci.yml`, which tagged releases also call. The branch-only workflows are
  removed.
- Tests that could not fail were made able to fail (reader assertions,
  movement-comparison gates, benchmark counter equality, movement accounting
  in the corpus guards, the JSONL batch-column check).

## 0.5.1

- VALORANT 13.10 replays are supported: its payload transform is
  registered, and the CombatReport regional arrays and damage life-change
  members follow the handles 13.10 declares.
- Enable the structured-array routes from 13.01, 13.02 and 13.04–13.06
  on 13.10. This adds ActiveBlinds, KillData assists and other child rows.
  The kill extractors accept the build.
- CombatReport `DamageIcon` references and the 13.10 `TemporaryDeath`
  life-change array are typed.
