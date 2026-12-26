# Changelog

## [Unreleased]

Changes after 0.9.0 (#101-#111): more typed fields and array routes, readers for
the RPC windows an export preserves raw, native Rust gameplay/match summary CLI
and checkpoint indexing, a large set of Python tactical & evidence tools, and
whole-codebase correctness and performance passes.
No Parquet column was removed; `vrfkit gameplay [--json]` adds a new match
summary subcommand. Re-export to pick up the new values: they add child rows and
fill cells that were null.
Measurements and method: [DATA.md](docs/DATA.md#whats-new-after-090) and
[PERFORMANCE_NOTES.md](docs/PERFORMANCE_NOTES.md#whole-codebase-passes-107-109).

### Verification and publication

- The workspace selects 1677 Rust tests (Linux), 1658 Rust tests (Windows)
  and 1671 Rust tests (other Unix). CI runs the Rust example tests
  separately. The tools suite has 5168 Python tests.
- Added `vrfkit gameplay <file.vrf> [--json]` for identifier-free native match
  summaries without Parquet export, `CheckpointReader` for indexed per-snapshot
  seeking, opt-in declaration-checked wire routes (`ReadOptions::with_wire_values`),
  count-only movement mode, and native Rust `gameplay` modules (`economy`,
  `connections`, `targets`, `abilities`, `effects`, `health`, `inputs`).
- Hardened vendored `oozextract` codecs (Mermaid, Kraken, Leviathan, tANS,
  Huffman, 32-bit bounds) and optimized Mermaid short copies, bitio overlapping
  word copies, nullable Arrow column building, grammar-only `validate`, and
  `vrf-schema` incremental alias accounting.
- `verify_build_corpus.py --executor process` can run the per-replay checks
  in parallel interpreters. The verifier checks oracle rates against the
  printed block counts and uses one manifest snapshot for all checks.
  The raw-field catalog shares paths between entries and merges repeated
  keys in bounded Arrow batches.
- `inspect --json --redact-identifiers` clears the friendly name, session
  GUID and timestamp ticks. Terminal reports escape control characters in
  replay text. Review local paths before sharing diagnostics.
- Export checks a nonempty destination for an existing export manifest,
  preserves Unix directory permissions and syncs each table and the manifest.
  On Unix it syncs directory entries before removing a prior copy. Windows
  retries transient rename failures. A failed final rename reports the
  completed stage for recovery. See [interrupted exports](docs/USAGE.md#if-an-export-is-interrupted).
- The component extractor refuses output in the input Paks tree. Report
  writers reject links and special files. Bundle publication checks that
  source files stayed unchanged.
- Bound decompression depth, pending network data and schema growth. The
  export summary records skipped movement properties and fast-forward flags.

### Typed output

- Type `PersonalizationComponent.SelectedV2[].{A,B,C,D}` (`Int32`),
  `Bomb_CombatReportComponent_C.HUDConfig` (`ObjectNetGuid`) and the Cypher cage
  projectiles' `ReplicatedMovement` (`Projectile_Gumshoe_4_CageTrap_C`,
  `Projectile_Gumshoe_Q_CageTrap_C`) (#102).
- Type `bInPersistentData` (`Bool`, checksum 4104327948; 189 groups, 4,416,215
  rows), `bShouldBeAttached` (`Bool`, 338,266 rows), `SpeedAlongSpline`
  (`Float`, 267,110 rows), `Life` (`Float`, 224,044 rows),
  `CachedAttributeSet` (`ObjectNetGuid`, 455,121 rows) and the three
  `BombPlayerState` component references (`ObjectNetGuid`, 210,473 rows each)
  (#104).
- Add the `UniqueNetIdRepl` type for `BombPlayerState.UniqueId` and
  `AllPlayersObfuscatedPlayerInformation[].SubjectUniqueId`: compact JSON in
  `value_str`. The id is an account UUID, not a display name; keep it private
  (#105).
- Type the seven remaining `ReplicatedMovement` classes. Three stationary actors
  use a form that refuses any present rotation angle, because no replay shows its
  width (#107).
- Check `checksum_table.rs` against all 1,073 manifests. Its 720 mappings
  include 154 from #104, 96 from #105 and four measured promotions
  (`RelativeScale3D`, `CreatedByCharacter`, `LocationOffset`, `RotationOffset`).
  The 18 weapon and melee groups now decode scale by checksum. The scoped
  evidence file holds 237 identities.
- Remap six component instances to their declaring class:
  `FizzleTimerStateMachine` (#102), `DashStateMachine`, `SlowRoundStateMachine`,
  `ReclaimStateMachine`, `EquippableStateMachine_FireLaser` and
  `EquipmentChargeComp` (#105). `MapTargetingState` stays unmapped: the Blueprint
  and native classes share its name.
- Decode measured armor RPC parameters by declaration and retain markers for
  zero-bit calls. The armor reader checks the named and raw forms.

### Array routes

- Match measured `ServerActiveEffects` members by handle and name. Decode
  `EffectID`, `SourceID`, `Socket` and `249`. The `array_leaf_refusals` counter
  appears for both main and checkpoint fields, including at zero.
- 18 measured routes, up from 12. New: `SoundTheAlarm.SpottedCharactersOnDeath`
  and the nested `AbilityCastsThisRound[].EffectLocations` (#102),
  `ActorListTransitionContext.Actors` (1,037,606 children) and
  `PlayspaceComponent.AuthPlayspaces` (940,823 children) (#104), `AttachChildren`
  (134,599 children) and `AttachmentDataAssets` (369,301 children) (#105).
- Widen `FocusProjectiles` to every character PC group and both declaration
  layouts on 26 builds (505,194 parents, 190,919 children, 2,365 trailers), and
  admit Swiftplay's `SoundTheAlarm` group (2,664 parents, 6,100 children).
- Each new route has its own `route_children_*` manifest key and entry in the
  `Route children:` line; empty-delta trailers and, on the single-object routes,
  declaration refusals are counted too. Every counter prints at zero.
- Withhold the children of an array that is incomplete or ambiguous, and keep the
  raw parent: combat-report and ability arrays that fail partway, partial
  inventory and life-change arrays, and arrays that repeat a wire index or handle
  (one `array_leaf_decode_errors` refusal in an otherwise clean walk) (#108).
- Round, economy, effect-location and array-owner expansion requires the declaring
  class. A look-alike name stays raw (#108).

### Parser and CLI fixes (#108)

- A packet with a truncated controller index no longer publishes an actor, and a
  failed partial reopen retires only the actor it displaced.
- Reassembled-bunch diagnostics name the completing fragment, and an unnamed
  channel close reason keeps its raw number.
- A checkpoint alias that would overwrite an earlier group's key is refused.
- A missing or empty path is refused in both the `--name value` and `--name=value`
  spellings, another option is never taken as a path, and `--help`/`--version` are
  not read past `--`.
- Bound diagnostic path text (8 MiB), struct-array path text (16 MiB per walk) and
  formatted-name caches. An Arrow offset overflow is an error instead of a panic.
- 32-bit x86 builds write dictionary footers that PyArrow can open.

### Rust API

Source-breaking for some callers; existing `ReplayReader` calls still compile. See
[Additions after 0.9.0](docs/RUST_API.md#additions-after-090).

- Limit schema lookup rebuilds and keep canonical paths ahead of aliases.
  `SchemaLimits::with_max_lookup_rebuilds` sets the budget. Register groups
  via the cache. The unused mutable group lookup and direct group merge,
  transform integer helpers, three unused network error variants and unused
  overlay entry points have been removed. The [migration guide](docs/RUST_API.md#additions-after-090)
  lists the names and replacements.
- `vrf_decode::FieldType` gains `UniqueNetIdRepl` and
  `StationaryRepMovement { location }`, and `DecodeError` gains
  `UnsupportedStationaryMovement`: an exhaustive `match` needs new arms.
- `vrf_export::NetGuidRecord.path` is `Arc<str>` (was `String`),
  `vrf_schema::NetGuidEntry.path` is `&Arc<str>` (was `&str`), and
  `vrf_decode::FlattenedField.raw_bits` is `SmallVec<[u8; 16]>` (was `Vec<u8>`).
- `vrf_container::validate_known_event` is the one Event validator behind the
  export writer (`Layout`) and `vrfkit::gameplay::native_event` (`Strict`).
- `vrfkit::gameplay` gains `damage_events`, `round_result_events`,
  `team_economy_events`, `kill_events` and `round_info_events`, and accepts the
  Swiftplay round-phase group.
- `ReadOptions::with_movement_wire` opts in to raw movement input records
  (default off).
- New `vrf-decode` readers: `gameplay_effects`, `cellular_patch`, `input_event`,
  `unique_net_id`, `connection_status`, `damage_assists`, `reset_pose` and
  `temporary_death`.
- New lower-level entry points: `read_chunk_header`, `read_replay_data`,
  `StructArrayDecoder`, `validate_field_reader`, `validate_effect_blob_reader`,
  `TableWriter::push_buffer`, field declaration observers
  (`walk_frames_with_exports`), and the `field_exports` and `movement_wire`
  examples.

### Python tools

- Retain conflicting death-event labels for diagnosis. Require the
  measured group, name, tag and complete payload before using a death,
  ultimate or objective in verified tactical evidence.
- Refuse ambiguous Parquet columns and filters that do not give one
  Boolean per input row, including probes used to skip row groups.
- Protect replay filenames and headers across shared file writers. Keep
  absent checkpoint paths available for the exporter. Read UTF-8 manifest
  objects consistently across the main stream and checkpoints.
- Check that every dense array index and terminator is present, preserving
  the error labels of each reader. Reject ambiguous Rust table declarations
  before checking overlay coverage and documentation.
- Scope spike attempts to the round, component and bomb lifetime. Count
  repeated switch events, respect defuser clears and require a shared
  defuser for checkpoint credit. Clear unreadable defuse snapshots, require
  usable progress for a restart and keep ambiguous bomb sites unknown.
  Refuse conflicting typed and raw scalar
  evidence in the spike interaction and gunfight reports.
- Reject invalid checkpoint declaration keys and non-text names in the
  shared readers. A member with an out-of-range handle or a different
  exported slot invalidates its own checkpoint scope. Match snapshot labels
  across selected fields, actor opens, NetGUIDs and declarations. Repeated
  IDs at different indices still belong to independent snapshots.
- Reject conflicting typed values on raw FastArray and ground-volume
  windows. Check the original row and coordinate types when reusing an
  RPC decode in the preserved-window audit.
- Tie spike custody to one actor lifetime and retain the order of inventory
  changes within a frame. Map clicks use the ability actor's owner through
  the click row. Multi-click vector checks require exact finite coordinates.
- Compare reward payments in both serialization orders at the same replay
  timestamp. Record overtime resets with a separate missing-player grant
  when both grants and the resulting balance agree.
- Check both unsigned coordinates before pairing damage and rope evidence.
  These lookups now handle the full actor and timestamp range.
- Add [tactical reports](docs/USAGE.md#tactical-engagements-and-match-reports).
  `extract_engagements.py` joins damage, alerts, deaths, assists and rounds
  for opening pairs, trades, last-player windows and the observed lineup
  at plant. `match_report.py` includes those files and writes JSON and
  three Parquet tables for match, team, round and player review. Compare
  opening trades and outnumbered retakes using the reported denominators.
  Both tools compare `characterUltimateUsed` events with `bUltimateActive`
  writes and distinguish an initial true flag from an observed rise.
- Add `extract_round_participants.py` for sparse `PenalizedPlayers` lists,
  with independent round event and optional checkpoint comparisons.
- Add `extract_respawn_counts.py` to compare checkpoint character and
  inventory counters with prior reset calls on the same body.

- Earlier work added 32 extractors and 6 checks. [USAGE.md](docs/USAGE.md#analysis-helpers)
  lists what each writes.
  - #101: `extract_gunfight_state.py`, `extract_spike_interactions.py`,
    `extract_map_targeting.py`, `extract_input_events.py`.
  - #105: `extract_unique_ids.py`.
  - #107, combat and lives: `extract_combat.py`, `extract_firing.py`,
    `extract_health.py`, `extract_armor.py`, `extract_lives.py`.
  - #107, abilities and effects: `extract_ability_outcomes.py`,
    `extract_ability_resources.py`, `extract_cast_effects.py`,
    `extract_gameplay_effects.py`, `extract_effect_states.py`,
    `extract_continuous_effects.py`, `extract_blinds.py`, `extract_smoke_aim.py`,
    `extract_levitation.py`, `extract_cellular_patches.py`,
    `extract_patch_effects.py`, `extract_patch_geometry.py`,
    `extract_force_modules.py`.
  - #107, input, movement and other streams: `extract_input_actions.py`,
    `extract_item_sequences.py`, `extract_slot_modifiers.py`,
    `extract_hold_interactions.py`, `extract_movement_inputs.py`,
    `extract_movement_effects.py`, `extract_aim_targets.py`,
    `extract_connection_changes.py`, `extract_recovered_rpcs.py`.
  - #107 checks: `check_preserved_windows.py`, `check_rpc_frames.py`,
    `check_unique_ids.py`, `check_connection_status.py`,
    `check_paprika_movement.py`, `check_spawn_rotations.py`.
- The readers account for all 5,872,420 main-stream windows that exports of the
  1,073-replay corpus preserve raw ([inventory](docs/RECOVERED_RPCS.md)). The
  export itself is unchanged: the raw rows and the `unresolved` counter remain.
- `extract_ability_stats.py` reads the typed `EffectLocations` rows, and
  `extract_map_targeting.py --recover-unresolved` adds declaration-checked calls.
- Extractors keep an actor's lifetime across `dormant`, read the 11.06-12.00
  health RPC handles, and take the plant site from the replicated value (#104,
  #105).
- `to_valplay_bundle.py` streams complete packets instead of loading
  `fields.parquet`, and drops every decoded RPC array child because the parent
  blob carries it. The bundle schema version is still 2 (#105, #106).
- `export_jsonl.py` formats in Arrow buffers, and `benchmark_resources.py` gains
  `--low-resource` (#106).
- Tools refuse duplicate JSON keys, non-finite numbers, out-of-range clocks and
  NetGUIDs, conflicting typed values and unreadable optional tables instead of
  publishing partial output (#109).
- Outputs are staged, rechecked and replaced atomically; paired outputs roll back
  together. Text I/O is UTF-8 with LF, and diagnostics survive CP949 and CP1252
  consoles (#109).

- Checks no longer pass without evidence. `check_decode_errors_corpus.py` gates
  every network loss counter in the main and checkpoint passes (it read 7 of 19,
  and none with `--checkpoints`), and `benchmark_resources.py` gates the same
  lines. `check_unique_ids.py` fails on a listed player without a verified id,
  `check_paprika_movement.py` on an unexplained anchor and `validate_corpus.py`
  on a replay with 0 content blocks. `check_entry_survival.py`,
  `check_rpc_frames.py`, `validate_ability_array_evidence.py` and an empty corpus
  exit 2 when nothing could be checked.
- `validate_ability_array_evidence.py` reads 11.06 member handles from the
  export's declarations, `validate_metrics_corpus.py` tells `1` from `1.0`,
  `compare_with_csharp.py` no longer reads a NaN as a match, and
  `check_docs.py` checks wrapped links and the measured route count.
- `to_valplay_bundle.py` publishes `null` for an effect value that does not fill
  its declared bits and for a missing spawn axis, passes an undecoded shot flag
  through, and counts non-finite event values, repeated effect tags and
  unpublished attack vectors. Events are unchanged on five exports.
- `export_replays.py` cancels its running export on SIGTERM and SIGHUP and kills it
  on a second signal, prints the corpus scope and result counts each pass, exits 1
  when it finds no replay and survives a passing read error under `--watch`.
- Published files and report directories get ordinary (umask) permissions, not
  0600 and 0700, and a rewrite keeps the target's mode. An output that names an
  input in another letter case is refused.
- `check_entry_survival.py` finds a `*` route whose field changed checksum,
  `check_checksum_types.py` prints every resolution step and untestable reason at
  zero, and `apply_type_corrections.py` refuses a glob that reaches only entries an
  exact correction already pins.
- `check_export_baseline.py --update` refuses to pin another replay under the
  stored name. `validate_type_evidence.py` reports a null `typed_mismatch_count`
  when it compared no typed values.
- The export discovery skips the `.working-*` directories of a killed
  `export_replays.py`, so a complete export inside one is not counted twice.
- A roster that gives one PlayerState two subjects is rejected.
  `verify_build_corpus.py` survives a failed progress write, and an interrupt
  cancels queued replays in the corpus audits and summaries.

### Performance

Blind, smoke, patch, ability and recovered RPC reports share field scans
with bounded buffers and independent fallback reads. Smoke and cellular
reports retain the movement samples around their queries. Movement-level
checks store compact numeric arrays for corpus statistics.

Each figure compares one pull request with its own base on the 13.01 reference
replay, so the rows do not add up ([method](docs/PERFORMANCE_NOTES.md)).

| Change | Workload | CPU | Peak RSS |
|---|---|---:|---:|
| #106 | `export --checkpoints` | -3.9% | -5.5% |
| #106 branch against #104 | export, bundle and two JSONL tables in sequence | -51.5% | -54.5% |
| #108 | `validate` | -8.96% | -1.54% |
| #108 | `export` | -5.40% | -0.75% |
| #109 against #107 | 15 Python workflows | -20.4% | -25.6% |

## [0.9.0] - 2026-12-18

Minor release: the Rust API changed (`FieldRecord.value`, several wire types), the
CLI gained `inspect --json` and order-independent arguments, and sixteen more
fields and three more array routes are typed on every build that carries them.
Rust API migration: [RUST_API.md](docs/RUST_API.md#migrating-from-082-to-090).
New output columns and manifest keys: [DATA.md](docs/DATA.md#whats-new-in-090).
Measurements and method: [PERFORMANCE_NOTES.md](docs/PERFORMANCE_NOTES.md#090-performance-and-peak-rss-pass).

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

Paired medians on the reference replay `02d4d478` against `v0.8.2`: `validate`
537.8 -> 519.4 ms (-3.4%), `export` 671.8 -> 645.5 ms (-3.9%) with peak RSS
64.1 -> 59.9 MiB (-6.6%), `export --checkpoints` 685.9 -> 658.2 ms (-4.0%) with
peak RSS 102.9 -> 94.3 MiB (-8.4%), and `export --checkpoints --low-resource`
peak RSS 64.1 -> 48.2 MiB (-24.8%).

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

- Nine resolved point-in-time documents moved to [`docs/archive/`](docs/archive/)
  (indexed in [`docs/README.md`](docs/README.md)); links into them were updated.
- `README.md` and `docs/USAGE.md` were condensed and refreshed for 0.9.0.
- `tools/check_docs.py` now always runs its mojibake check (Hangul or U+FFFD in a
  checked doc); `--check-mojibake` is accepted and does nothing extra. One
  mis-decoded `[0,1]^2` in `docs/USAGE.md` was repaired.
- Suite sizes: 1003 Rust tests (Windows), 1002 (non-Windows) and 1623 Python tests.

## 0.8.2

### Performance

All optimizations keep **100% byte-identical** Parquet output across all six
main and seven checkpoint tables, with zero `unsafe` code and zero new
dependencies. On the reference 13.01 replay (`02d4d478`, paired medians vs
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
  hit rate, 6,634 -> 155 whole-memo clears on `02d4d478`), and caching
  `GroupHashState` in `Resolution`.
- Resolve `ArrayRoutePlan` once per replay and lend `&mut ExportStats` across
  packets instead of resetting and swapping per packet.
- Add a 64-bit register fast path to `BitReader::read_int_packed` (>=40 bits
  remaining), shifted last-word load in `load_u64_padded`, in-place
  `parse_bunch_header` fill, targeted movement/bit-copy inlining, compile-time
  adjacent S-box fusion on 11.06 and 13.08, and a 32-entry stream-failure
  formatting cap.
- Speed up `tools/export_jsonl.py` by 28.3% on `02d4d478` `fields.parquet`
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
a public Rust reader API. Read the two migration guides before updating a
consumer or a strict output validator:

- [Output counters and the Reader API](docs/archive/PHASE_C_MIGRATION.md)
- [Error, network and publication changes](docs/archive/FINAL_CONSOLIDATION_MIGRATION.md)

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
  [the route](docs/archive/PHASE_C_FOCUS_PROJECTILES.md).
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
- Short direct partial-bunch buffers are refused explicitly, and packet bit
  lengths use checked wide arithmetic.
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
- The structured-array routes admitted on 13.01--13.06 are admitted on 13.10
  too, so its ActiveBlinds, KillData assist and other route children are
  emitted, and the kill extractors accept the build.
- CombatReport `DamageIcon` references and the 13.10 `TemporaryDeath`
  life-change array are typed.
