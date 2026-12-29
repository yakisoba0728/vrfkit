# vrfkit usage

The CLI, output schemas, library use, `tools/` scripts, and validation suite.

See the [project overview](../README.md) and [documentation index](README.md). For a first checkout, source pin and
executable Rust/Python recipes, start with the [adoption guide](ADOPTION.md).
For upgrades, check the [changelog](../CHANGELOG.md) and
[Rust API changes](RUST_API.md#additions-after-090).

## Jump to a task

| I want to... | Go to |
|---|---|
| Build the CLI and choose its features | [1. Build](#1-build) |
| Check a replay's container or framing, summarize a match, or export it | [`inspect`](#inspect), [`validate`](#validate), [`diag`](#diag), [`gameplay`](#gameplay), [`vrfview`](#vrfview), [`export`](#export) |
| Recover from an interrupted export | [If an export is interrupted](#if-an-export-is-interrupted) |
| Process a folder of replays incrementally | [Incremental folders and replay timelines](#incremental-folders-and-replay-timelines) |
| Look up a table, column or manifest key | [3. Output](#3-output), [checkpoint tables](#checkpoint_fieldsparquet), [`manifest.json`](#manifestjson) |
| Read the export from Rust or depend on a crate | [4. Using it as a library](#4-using-it-as-a-library) |
| Find the `tools/` script for a job | [5. `tools/` reference](#5-tools-reference), [generators](#generators), [validation](#validation) |
| Convert an export for Python, JSONL or another consumer | [Downstream conversion tools](#downstream-conversion-tools) |
| Derive rounds, economy, damage, spike custody or effects | [Analysis helpers](#analysis-helpers) |
| Check the evidence for a type or an array expansion | [Type and array evidence](#type-and-array-evidence), [raw-property inventory](#raw-property-inventory) |
| Measure export performance | [Timing](#timing), [paired comparisons](RESOURCE_BENCHMARKS.md) |
| Prove a change did not move output | [6. Validation suite](#6-validation-suite), [Regression guards](#regression-guards----after-non-trivial-changes) |
| See which builds are supported and what is not | [7. Supported builds](#7-supported-builds), [8. Known limits](#8-known-limits) |

## 1. Build

The current release is **0.9.0**. This guide also covers
[unreleased v0.10.0 changes](../CHANGELOG.md#unreleased). The `v0.9.0` tag lacks
`gameplay`, `vrfview` and some tools and output keys. Use the documentation in the
[source checkout](ADOPTION.md#select-and-record-the-source) you build.
The crates are source dependencies. Record `git rev-parse HEAD` for upgrades.

See [build instructions](../CONTRIBUTING.md#build). The default `export` feature
adds the Parquet writers and native viewer conversion. With
`--no-default-features`, help lists only `inspect`, `validate`, `gameplay` and
`diag`. Both `export` and `vrfview` are unavailable. That build omits Arrow,
Parquet, Zstd and the gzip writer.

## 2. CLI

```
vrfkit inspect  <file.vrf> [--redact-identifiers] [--json]
vrfkit validate <file.vrf> [--diagnostics | --redact-identifiers]
vrfkit gameplay <file.vrf> [--json]
vrfkit diag     <file.vrf> [--json <path>] [--include-payloads | --redact-identifiers]
vrfkit vrfview  <file.vrf> [--sample-hz <rate>] [--gzip] [--out <file> [--force]]
vrfkit export   <file.vrf> --out <dir> [--checkpoints] [--low-resource] [--progress] [--cancel-file <path>]
vrfkit --help | -h       # also `vrfkit <subcommand> --help`
vrfkit --version | -V    # also `vrfkit <subcommand> --version`
```

The commands use `vrfkit` as shorthand: after a source build run
`./target/release/vrfkit` (Linux/macOS) or `.\target\release\vrfkit.exe`
(PowerShell) unless it is on `PATH`; a custom `CARGO_TARGET_DIR` moves that
directory.

**Argument order.** The file and the options may come in either order
(`vrfkit export --out out match.vrf --checkpoints`). A valued option takes
`--out dir` or `--out=dir`; each flag and option may appear once, and anything
else is refused. `--` ends the options, and the one argument after it is the
file whatever it looks like. The space form takes the next argument as its
value unless that names another option of the command or is `--`, so a path
that matches an option needs `./`: `--out ./--progress` names a directory,
while `--out --progress` reports a missing output path. `--help`/`-h` and
`--version`/`-V` count where an option may stand, and any replay path starting
with `-` needs `./` or `--` (for example `./-x.vrf` or `-- -x.vrf`). Note
`--json` is a path for `diag` and a plain flag for `inspect` and `gameplay`.

`--help` and `--version` print to stdout and exit 0. In `vrfview`,
`gameplay --json` and `inspect --redact-identifiers`, read errors suppress
input paths and surplus argument values. Other modes can print paths and
replay text. Keep local diagnostics private. Usage and I/O errors exit 1. The executable rejects non-UTF-8 arguments with exit 2 before
dispatch. For `validate`, distinguish this from a printed no-content verdict.

**File input.** All six commands read the replay through the same read-only,
chunk-buffered file input: `validate`, `gameplay`, `vrfview`, `export` and `diag` retain no owned copy
of the replay, and `inspect` reads only the preamble and chunk headers, seeking
over every body (the measurements are in [CLI input](CLI_INPUT_STREAMING.md);
`export --checkpoints` adds a separate checkpoint cursor). Keep the input file
unchanged until the command completes. This does not impose a fixed
process-memory limit.

`export --low-resource` disables parallel decompression, table workers and
concurrent checkpoint decoding. It runs the same encoders synchronously.
Memory use still depends on the input and buffers. See the
[resource benchmark procedure](RESOURCE_BENCHMARKS.md) to compare modes.
`--progress` reports the main file cursor on stderr, then checkpoint and table
completion; only `export: complete` means publication succeeded. Create the
file named by `--cancel-file` to request cancellation at a chunk boundary or
before publication (keep it outside the export, and remove it before
restarting).

### Incremental folders and replay timelines

The first command creates one verified export per input. For the timeline,
set `EXPORT_DIR` to a single completed `export/` directory. For the patch
comparison, `exports` must contain samples from both builds.

```bash
python tools/export_replays.py --exe ./target/release/vrfkit --corpus demos --out processed --low-resource --checkpoints
python tools/replay_timeline.py --export "$EXPORT_DIR" --out timeline.json --from-ms 60000 --to-ms 90000 --pawn 1234 --abilities --effects
python tools/check_entry_survival.py --root exports --compare 13.10 13.11 --json patch.json
```

The folder command reads top-level VRFs one at a time. Each result holds
`export/` and a receipt keyed by replay contents, executable and checkpoint
mode. Before skipping a replay, a rerun checks the saved output hashes and
requires unambiguous JSON with a Boolean checkpoint flag. Use a fresh output root
if you edited a saved table. Each pass prints the corpus scope and
`exported N / unchanged N / failed N`. A pass that finds no top-level `.vrf`
exits 1. `--watch 15` polls every 15 seconds and reports only when it attempts
an export or the scope changes. File identity, size and timestamps must be
stable across two polls. The command retries an unreadable folder. An unreadable
subdirectory only turns the scope's counts into `?`. Ctrl+C,
SIGTERM and SIGHUP cancel the current child cooperatively; a second one, or 60
seconds without an exit, kills it.

The timeline lists round starts, side switches, deaths, ultimate uses and spike
events. Use integer replay milliseconds in the unsigned 32-bit range. The start
is inclusive and the exclusive end may reach 4294967296. A malformed timestamp,
non-null word outside the unsigned 32-bit format or nonnumeric selected movement
value stops publication. Optional actor/effect markers refer to record
indices of the lifecycle and player-effects extractors, are observations, and
equal timestamps do not establish cross-table order. `--pawn` selects movement
rows by character NetGUID only (omit it to skip movement). `--out` refuses the
name of any table of the export.

`check_entry_survival.py --compare FROM TO` checks one patch transition; it
requires both releases, judges exceptions for the target and exits 2 when that
release has too few replays to judge. With
`verify_build_corpus.py`, pass `--parser-commit` only when the executable's
build commit is known. The default `--executor thread` uses a shared Python
interpreter. `--executor process` runs each audit worker in a separate
interpreter, which can speed up the typed and GUID comparisons at the cost
of memory. `--jobs` limits concurrent replays in either mode. The per-build
`guid_case` breakdown separates exact and alias-assisted passes, affected files
and unmeasured files. Use
`check_checksum_types.py --require-complete` to reject orphan checkpoint fields
or a sample with no testable identities; a lone checkpoint declaration table is
always an error.

### `gameplay`

Run `vrfkit gameplay match.vrf` for a main-stream summary. Use
`vrfkit gameplay match.vrf --json > match.json` for schema version 1.
It covers replay-local players, team evidence, played rounds and surrender
awards, spike custody at each plant, deaths, KillData, reward lifetimes and
coverage counters. Missing optional values are JSON `null`.

A successful command produced a report. Check `coverage.block_verdict`
separately. Player names and account identifiers are omitted. Keep the
file private because local references and replay text can still be
sensitive. See [the gameplay API](GAMEPLAY_API.md#cli-output) for the
fields and evidence rules.

### `vrfview`

Convert a recording to a redacted v1 viewer bundle without an intermediate
export. Use the default source build and redirect stdout to a new file.
For platform-specific commands, see [Open a replay in vrfview](ADOPTION.md#open-a-replay-in-vrfview).

```bash
vrfkit vrfview match.vrf > viewer.json
vrfkit vrfview match.vrf --sample-hz 4 --gzip > viewer-4hz.json.gz
```

`--sample-hz` takes an integer from 0 through 1000. The default is 12.
Zero retains distinct valid timestamps and can increase output size.
Higher rates cannot recover missing observations. A rate of 1001 fails
before input access. `--gzip` writes one anonymous member with zero mtime
and refuses terminal output. Inflation reproduces the plain CLI bytes at
the same rate, including the final LF. Discard any redirected output on error.

The main-stream pass requires identifiable players, finite movement for
unambiguous bodies and consistent round boundaries. Look for `format`
`vrfview`, integer `version` 1, `provenance.source` `vrfkit`,
`projection` `native`, `redacted` true and the chosen `sampleHz`.
Player IDs and labels are local. Movement and event patterns may still
identify a game. Review `provenance.layers` alongside counts. A partial
layer has gaps, an empty layer has no observations and an unavailable
layer was not measured. Checkpoints require a separate export.
For Rust callers, see [Write a viewer bundle](RUST_API.md#write-a-viewer-bundle).

### `inspect`

Read ReplayInfo, the header, branch and chunk summary without decoding
replication payloads. Use the branch to check the supported-build list
and the info flags to check container encryption.

The [public 12.09 match](MOVEMENT_COMPARISON.md#executed-public-input-verification)
produces these header and chunk summaries at `cb96bd5b`.

```text
=== Header ===
  Replay version:   5.3.2 (changelist 2152135172)
  Branch:           ++Ares-Core+release-12.09
  Network version:  19
  Engine net proto: 32
  Game net proto:   0
  Flags:            0x0002
    HasStreamingFixes:      true
    GameSpecificFrameData:  false
  Platform:         LinuxServer
  Levels:           1

=== Chunks ===
  ReplayData:       22 chunks (54933362 bytes)
  Checkpoint:       21 chunks
  Event:           254 chunks
  Unknown:           0 chunks
  Header (extra):    0 chunks
```

`Unknown` counts unrecognized chunk types. `Header (extra)` counts header
chunks after the first. Both lines appear even at zero.

**`--json`** writes one object with the following keys.

| Key | Contents |
|---|---|
| `file_size_bytes` | Encoded input size |
| `replay_info` | `length_in_ms`, `network_version`, `changelist`, `friendly_name`, `is_live`, `timestamp_ticks`, `compressed`, `encrypted`, `encryption_key_bytes` and `custom_versions`. Only the key length is reported. |
| `header` | Validated network version, session GUID, engine and build settings, level names and times, record limits and extension data |
| `chunks` | `replay_data.count`, `replay_data.bytes` and counts for `checkpoint`, `event`, `unknown` and `header_extra` |

Use `header.replay_version.branch` to identify the build. The
[manifest](#manifestjson) explains the two network versions.
Non-finite record limits are `null`. On the extended layout,
`header.valorant_header_extension_hex` preserves the bytes as a hex string
and `header.valorant_header_extension` supplies text when the extension is
one NUL-terminated string. Both are `null` on the legacy layout.
`header.game_specific_data_lengths` gives byte lengths and omits the
contents, which can include match rosters. Text mode escapes control
characters so each value stays on one line.

**`--redact-identifiers`** prints `Friendly name: [redacted]` in text and
sets `replay_info.friendly_name`, `replay_info.timestamp_ticks` and the session
`header.guid` to `null` in JSON. All other fields remain, including file size,
duration, level names, extension bytes, roster byte lengths, custom-version
GUIDs and chunk counts. Review these details before sharing. The flag applies
only to `inspect`. Both `diag` and the export manifest retain the input path.

### `validate`

The grammar oracle walks ReplayData payloads that reach content-block
framing and reports a block pass rate. It writes no files. These are
selected lines for the [same 12.09 match](MOVEMENT_COMPARISON.md#executed-public-input-verification).

```text
  Total content blocks: 792498
    Deleted:            0
    Unopened channel:   0 bunches / 0 bits
    Malformed framing:  0
    Transform failed:   0
    Field stream failed:0
    RPC payload lost:   0
    RPC unresolved/raw:9151
  Unknown chunks:       0
  NOT COVERED:          21 Checkpoint chunk(s) were NOT walked - this verdict covers the ReplayData stream only (use `export --checkpoints` to decode them)

  ORACLE PASS RATE:     100.000000% (792498 / 792498 blocks passed)
  VERDICT: PASS - ReplayData block validation passed (exit 0)
```

The denominator counts RepLayout and ClassNetCache blocks. Deletions
are excluded. All 792,498 scored blocks passed here, even though 9,151
RPC payloads remained unresolved. The reader retained those payloads.
A `?` for `RPC payload lost` means the count preserved exceeds the count
of failures, an accounting error that also contributes to
`content_blocks_lost`.

A printed verdict gives exit 0 on a pass, 1 on counted failures and 2 if
there are no RepLayout or ClassNetCache blocks to score. No content takes
precedence over the failure count. An unreadable file, unsupported build or
usage error produces an `error:` line and no `VERDICT`.

- `ReplayData unread` (`replay_data_trailing_bytes` in the manifest and the
  diag JSON) counts ReplayData bytes no reader consumed (an outer chunk longer
  than its inner size, archive bytes the Oodle codec never read); any nonzero
  count fails the verdict.
- The oracle walks the **ReplayData stream only**; checkpoint chunks are listed
  under `NOT COVERED` (use `export --checkpoints`). Partial reassembly
  rejections discard payloads before block framing and are also reported there:
  they are excluded from the score and the exit verdict, so a pass does not
  establish end-to-end preservation.
- The verdict also fails on malformed packets, bad bunch headers, unfinished
  partials, channel and partial resource limits, bunches dropped because their
  channel had no open actor, and package-map export bunches. The reader
  counts the latter under `Package map exports:` and stops reading that
  bunch at the exports. A rejected partial open remains outside the block
  score. If it displaced a live actor, that actor is retired. Later complete
  bunches dropped on the unopened channel count as loss. An older partial
  open that fails on completion cannot retire a newer actor. An explicit
  close on the final fragment still closes the channel.
- A pass covers the measured blocks. Values can still lack a known type
  or meaning. `RPC unresolved/raw` includes whole unparsed tails and
  unresolved standalone RPC blocks.
- Validation prints up to 32 stream failures
  (`=== Stream failures (N shown) ===`) and always prints the
  `=== Diagnostic Events (N total) ===` header, even for an empty log. The
  diagnostic log stops at 16,384 events or before actor and archetype path text
  would exceed 8 MiB. After the first omission the header reports the retained
  and dropped counts. The skip breakdown covers retained events only.
  `--diagnostics` prints each retained event in full.

Rejected partial fragments and abandoned accumulators are preserved in
[`partials.parquet`](#partialsparquet); they stay unresolved and never enter
the block validation numerator.

### `diag`

Walk ReplayData and checkpoint streams without writing Parquet:

```bash
vrfkit diag match.vrf --json failures.json
vrfkit diag match.vrf --json failure-samples.json --include-payloads
```

JSON schema version 4 separates main/checkpoint counters and aggregates by
stream kind, cause, resolved group, function count and handle. Each failure
aggregate carries `reconciled` (its totals agree with the pass's own net
counters, which the one-line `diag:` receipt on stderr also prints).
`chunks` and `checkpoint_meta` also carry the ExternalData blobs and bytes and
the GameSpecificFrameData bytes the DemoFrame walk skipped undecoded, and the
frames whose time was NaN or infinite (`replay_data_non_finite_frame_times`,
`non_finite_frame_times`). Totals include every failure; distinct cells are
bounded with an explicit overflow bucket, so check it before treating the
listed groups as a complete distribution. Whole RPC payloads preserved by the
parser are counted separately from lost streams.

Pre-framing partial diagnostics have their own denominator (`partial_bunches`)
and accepted-fragment counter (`partial_fragments`); cause counts separate
missing initial fragments, overlapping initials, mismatched continuations,
alignment refusals, payload overruns (`partial_payload_overrun`), channel
closure and resource limits. The unclassified and overclassified residuals are
error events, not a rejected-fragment percentage (one fragment can trigger
more than one cause).

The `net_main` and `net_checkpoint` objects include `malformed_packet_bits`,
`rep_layout_export_bits`, `package_map_tails` and `package_map_tail_bits`.
See [Reader counters](RUST_API.md#scope-and-quality) for the counting rules.
These four diagnostics are absent from the export manifest.

Payload samples are off by default. `--include-payloads` adds bounded decoded
byte samples (prefixes marked truncated). The file path and group identifiers
remain in either output. A successful exit means the walk completed, not that
the replay was lossless: use `validate` for the ReplayData verdict.

### `export`

```bash
vrfkit export replay.vrf --out out/replay
vrfkit export replay.vrf --out out/replay --checkpoints
```

`--out` must be new, empty, or hold only what an export writes (the thirteen
tables and `manifest.json`). A non-empty destination needs a regular
vrfkit manifest of at most 128 MiB with source metadata, replay build,
movement row count and net-field export groups. The CLI checks it again before replacing the old
export. Unrelated entries, including subdirectories and the input replay,
make `export` exit 1 before decoding. A symlink to an existing directory stays
in place and the export replaces its target. A dangling link fails before
decoding. On Unix the replacement keeps the directory's permission bits.
A new directory uses the process umask. Ownership and ACLs are inherited
according to the filesystem's rules for newly created entries.

`--checkpoints` reads the Checkpoint chunks too and **additionally** writes
`checkpoint_fields`, `checkpoint_actors`, `checkpoint_net_guids`,
`checkpoint_blocks`, `checkpoint_guid_entries`, `checkpoint_export_groups` and
`checkpoint_export_fields` (`.parquet`). The separate checkpoint pass leaves
`fields`, `movement`, `actors`, `net_guids` and `events` unchanged. Both passes
share `partials.parquet`. Use `source` to distinguish them. Checkpoint movement
is counted in the manifest and omitted from `movement.parquet`.

#### If an export is interrupted

Every export writes a sibling directory `.<out>.vrfkit-staging-<pid>-<n>`.
After the writers flush their Parquet footers, the CLI calls `sync_all` on
every table and then on `manifest.json`. It moves a prior `--out` aside to
`.<out>.vrfkit-previous-<pid>-<n>` and renames staging to `--out`. Readers can
see a missing destination between those two renames. On Unix, the CLI syncs
staging and its parent before the moves, and the parent after each rename,
before deleting any backup. A failure to sync the new name leaves the prior
copy in place and reports the error. Other platforms, including Windows,
lack this directory sync step. Crash recovery depends on the filesystem and
storage device, including how they persist newly created ancestor directories.

- **A decode or write error** removes incomplete staging. A failed publication
  names the completed staging directory for recovery and attempts to restore
  any prior export. Windows retries transient rename failures for up to
  630 ms of backoff per rename. A prior output that gained unrelated files
  is kept at the reported backup path.
- **A killed process** can leave either incomplete or completed staging.
  A kill between the two moves leaves the prior export in the `previous`
  sibling. Check the manifest and tables before recovering any leftover.
- **The next export to the same `--out`** prints one warning per leftover
  and leaves it alone. Check for a running export before removing anything.
- **When scanning a directory of exports**, `validate_type_evidence.py`, `summarize_value_coverage.py` and
  `summarize_unresolved_fields.py` skip these names and list them under
  `skipped_generated_dirs`, as they do the `.working-*` directories of a killed
  `export_replays.py`; `export_scan.py` is the one definition. They also
  refuse a directory without `manifest.json`, since only a finished export has
  one.

#### Export summary

The `export` summary (`=== Export complete ===` and below) and progress
lines go to **stderr**. Redirect `2>` to capture them. `export` leaves
stdout empty. `inspect`, `validate` and `gameplay` print to stdout.
`diag` prints JSON to stdout unless you supply `--json <path>`.

```
  Sink tally:       1299168 fields / 342990 RPCs / 2028 opens / 1799 closes / 608080 content blocks
  Malformed pkts:   0        <- nonzero means framing is broken
  Struct blobs:     207 decoded / 0 failed
  Array leaf refusals: 0
  Route children:   563 player info / 8527 rewards / 4100 selected / 1386 kills / 1364 active effects / 2670 ignore actors / 0 blinds / 0 projectile path / 176 focus projectiles / 215 visible overrides / 46 using characters / 167 spawned attributes / 232 spotted characters / 727 effect locations / 589 actor list actors / 40 playspace auth playspaces / 129 attach children / 187 attachment data assets
  VisibleOverrides trailers: 5 empty deltas
  FocusProjectiles trailers: 4 empty deltas
  EffectLocations trailers: 0 empty deltas
  FocusProjectiles refused: 0 parent updates with a mismatched declaration
  ActorListActors trailers: 0 empty deltas
  PlayspaceAuthPlayspaces trailers: 0 empty deltas
  ActorListActors refused: 0 parent updates with a mismatched declaration
  PlayspaceAuthPlayspaces refused: 0 parent updates with a mismatched declaration
  RPC param walks:  113215
  Decode errors:    0        <- check type, layout and payload integrity
```

The excerpt omits intervening lines. `Decode errors` appears in the
overlay block after the counters. Figures come from the
[13.01 reference export](../tools/baselines/export_02d4d478.json).

`Sink tally` counts what the sink wrote (its `fields` equals the
`fields.parquet` rows); `Route children` counts each measured array route's
child rows (18 measured routes), and
`RPC param walks` the walks that `Truncated RPCs` is a share of. `--checkpoints`
prints the same lines as `Checkpoint route children:` and `Checkpoint RPC
walks:`. `FocusProjectiles refused` (`Checkpoint FocusProjectiles refused`)
counts parent updates on an admitted build whose parent handle or member
declaration differs from the measured one; they stay raw and add no child. The
trailer lines and the refusal line print even at zero.

The exporter checks the movement RPC checksum and parameter declarations
before decoding. A mismatch keeps the entire RPC raw and adds a movement
error. `Movement properties` and `Checkpoint movement properties` count
unknown properties and their payload bits at both framing levels. Even a
zero-bit unknown preserves the raw RPC alongside any decoded moves. The
one-bit fast-forward flag has its own informational count. A set leading
bit or any data after the array terminator counts as an error.

`Movement components` (`N attempted / N complete / N errors / N empty`),
`Component envelopes` (`N validated / N payload bytes / N unused bits`),
`Component headers` (`N input / N discrepancy`) and their `Checkpoint ...`
twins report the native movement component counters
([native movement components](NATIVE_MOVEMENT_COMPONENTS.md#counter-and-source-api-migration));
every line prints even at zero. `tools/summary_counters.py` checks their
bookkeeping -- attempted = complete + errors, empty <= complete <= validated
envelopes <= attempted, component errors no more than `Movement errors`,
plausible unused-bit, payload-byte and header counts -- and rejects the
obsolete tail/trailer names. The decode-error corpus guard, the export-baseline
checker and the common build audit fail on any violation; a baseline that
still carries the tail/trailer names is refused, never converted.

`Struct blobs` is the output of the dedicated decoders for `RoundResults` /
`TeamEconomy` / `RoundInfos`. They are **additive**, so failing completely
moves no other counter -- when build 13.02 shifted a handle the entire summary
looked healthy while the match score simply disappeared. **`0 decoded` is an
alarm even if `failed` is 0.** On failure the `Struct blob err:` line names the
member and handle.

#### Reading the `Typed` ratio

```
  Typed:            85.3% (properties + RPC parameters)
```

The reference export reports `overlay_decoded_ok / overlay_rows_offered`,
or 843,283 / 988,995. The denominator includes both replicated properties
and RPC parameters offered to the overlay. Their coverage differs, so
adding parameters can lower the ratio while improving the export. Always
quote both counts and check the overlay revision. See [field
rows](#fieldsparquet) for what `raw_bits` and the parent row preserve.

---

## 3. Output

The 13.01 reference input was 48,215,213 bytes.

| File | Rows | Bytes | Notes |
|---|---|---|---|
| `fields.parquet` | 1,299,168 | 12,747,377 | |
| `movement.parquet` | 1,844,147 | 19,984,802 | |
| `actors.parquet` | 3,827 | 76,830 | |
| `net_guids.parquet` | 16,167 | 114,423 | |
| `events.parquet` | 195 | 12,455 | |
| `partials.parquet` | 0 | 2,505 | main-only; with checkpoints: 0 rows, 2,505 bytes |
| `checkpoint_fields.parquet` | 353,300 | 1,251,457 | requires `--checkpoints` |
| `checkpoint_actors.parquet` | 3,014 | 25,848 | requires `--checkpoints` |
| `checkpoint_net_guids.parquet` | 74,270 | 175,916 | requires `--checkpoints` |
| `checkpoint_blocks.parquet` | 22,247 | 112,798 | requires `--checkpoints` |
| `checkpoint_guid_entries.parquet` | 74,270 | 219,662 | requires `--checkpoints` |
| `checkpoint_export_groups.parquet` | 8,307 | 16,481 | requires `--checkpoints` |
| `checkpoint_export_fields.parquet` | 49,314 | 106,370 | requires `--checkpoints` |
| `manifest.json` | -- | ~672,600 | varies: it records `elapsed_ms` |

Use [`bench_export.py`](#timing) to measure runtime on your machine.
In the schemas below `?` means nullable. `str` denotes UTF-8, including Arrow
dictionary columns. The Parquet writer uses ZSTD and enables dictionaries
[per column](PERFORMANCE_NOTES.md#dictionary-encoding-is-chosen-per-column).
The [Rust declarations](../crates/vrf-export/src/schema.rs) give the exact
Arrow types and column order.

### `fields.parquet`

Replicated properties, RPCs, parameters, raw preservation rows and expanded
children. At most one `value_*` column is populated per row.

| Column | Type | Description |
|---|---|---|
| `time_ms` | u32 | Milliseconds since replay start |
| `packet_id` | u32 | Packet sequence number |
| `channel_index` | u32 | Actor channel |
| `actor_net_guid` | u32 | Actor NetGUID |
| `object_net_guid` | u32? | Subobject NetGUID. Null means an actor block. A transmitted zero remains zero |
| `group_path` | str | Export group path; expanded RPC parameters retain the enclosing `_ClassNetCache` group |
| `handle` | u32 | Property handle, enclosing function handle for expanded RPC parameters/children, or 0 for synthesized struct members and `MultiContents` items |
| `field_name` | str? | Declared name, qualified parameter, indexed path or reserved preservation marker. Null when unnamed |
| `compatible_checksum` | u32? | Checksum from the relevant field or parameter declaration when available |
| `bit_count` | u32 | Payload size in bits, or 0 for synthesized rows with no separate payload |
| `raw_bits` | bytes? | Retained payload. Use `bit_count` for its logical length |
| `value_i64` | i64? | Integer or reference |
| `value_f64` | f64? | Floating-point value |
| `value_bool` | bool? | Boolean |
| `value_str` | str? | Text or a structured value rendered as text |

Children synthesized from `RoundResults`, `TeamEconomy`, `RoundInfos` and
`MultiContents` carry a decoded value and an indexed name. They share the
parent's payload. These rows use `handle = 0`, `bit_count = 0` and null
`raw_bits` and `compatible_checksum`. Use the parent row for the wire data.
A zero handle alone can also identify a real property.

Qualified map cursor/click vectors use `(x,y,z)` in `value_str`; multi-click
vectors appear as additive indexed children immediately before their raw
parent, whose inner declaration handle differs from the exported enclosing
function handle. Heal and overheal-decay references (`HealCauser`,
`DecayCauser`, both RPCs' `EventInstigator` and `EventInstigatorPawn`) use
`value_i64`: a `DecayCauser` of 0 is the null NetGUID, and `EventInstigator` is a
PlayerController reference that may have no actor row. The player-state GUID
words `A` through `D` are `UInt32`, so their `value_i64` values are nonnegative.
Flattened names carry indices, for example
`Rounds[3].Reports[1].Interactions[0].DamageDealt`. Filter with
`LIKE 'Rounds[%].Reports[%].Interactions[%].DamageDealt'`.

Use `compatible_checksum` to investigate missing values. A matching
`CHECKSUM_TYPES` entry is a **fallback**, and cannot override an explicit
`Raw` or `Skip`, a stronger declaration or a failed decode. A field without
a name may lack a permitted lookup. A missing table entry can still have a
group-specific type. A null checksum says only that the exported row carries
none. Expanded children can have separately checked declarations. See
[overlay resolution](OVERLAY_RESOLUTION.md) and the
[checksum audit](CHECKSUM_TYPES.md).

A zero-bit marker can have null `raw_bits` or an empty buffer. A clean
movement RPC keeps its bit count and omits the raw body. A failed or partial
movement decode retains the whole RPC alongside any decoded prefix. Check
for stored bytes before attempting reinterpretation. A ClassNetCache block whose
group cannot be identified cannot be walked, so it is one **preservation row**
(`field_name` `__vrfkit_unresolved_class_net_cache_payload__`, `handle`
`u32::MAX`, the full payload in `raw_bits`), counted under `validate`'s
`RPC unresolved/raw` and excluded from `RPC payload lost`.

A content block can also hold a RepLayout prefix followed by a ClassNetCache
tail. Prefix properties keep their rows; two reserved names mark extra raw rows
from the tail, both with exact `bit_count`/`raw_bits`, null `compatible_checksum`
and null typed values (export metadata, not game properties):

| `field_name` | Meaning |
|---|---|
| `__vrfkit_chained_cnc_h1__` | Exact handle-1 RPC body, recognized only with the direct pre-remap `AbilitiesAndBuffsComponent` identity and the measured frame/flag checks: structural recovery, no GAS word semantics. |
| `__vrfkit_unparsed_rep_layout_tail__` | The whole remaining bit window when its inner framing is unknown or rejected; an unresolved RPC failure, counted as preserved when the raw copy succeeds. |

`RepLayout tails` and `Checkpoint tails` print the decoded/preserved split
(manifest: `rep_layout_cnc_tails_decoded`, `rep_layout_cnc_tails_preserved` per
stream). A malformed property length does not become a valid tail merely
because bytes remain.

### `movement.parquet`

Character position time series, 14 columns, all NOT NULL. Unreal's left-handed
Z-up system: positions in cm, yaw/pitch in degrees **[0, 360)** (the 16-bit UE
rotator scaled by 360/65536, so `pitch > 180` is a downward look), velocity in
cm/s.

| Column | Type | Description |
|---|---|---|
| `time_ms` | u32 | Milliseconds since replay start |
| `packet_id` | u32 | Packet sequence number |
| `character_net_guid` | u32 | Character NetGUID |
| `pos_x` / `pos_y` / `pos_z` | f32 | Position (cm) |
| `yaw` / `pitch` | f32 | Rotation (degrees) |
| `vel_x` / `vel_y` / `vel_z` | f32 | Velocity (cm/s) |
| `timestamp` | u32 | Server tick |
| `movement_state` | u8 | Transmitted state byte. See `bCrouchHeld` for posture evidence |
| `move_type` | u8 | 0=variant0 (no velocity) / 1=variant1 (velocity) |

- Observed `timestamp` values follow a [128 Hz clock](DATA.md#the-tick-is-128-hz-by-a-313-pattern-not-by-alternating)
  within rounds. Use `time_ms` for the replay timeline.
- `movement_state` and `move_type` were constant (0, 1) on every row of a
  527-replay sample spanning 13.01, 13.02 and 13.04. Both values are
  exported verbatim. Posture detail is `bCrouchHeld` in `fields.parquet`.
- For additional wire fields and exact packet identities, see
  [movement provenance](MOVEMENT_PROVENANCE.md). These companion values
  are available from Rust and separate from the Parquet schema.

### `actors.parquet`

One row per channel open/close (`event`): `open` / `close` / `dormant`, not
spawn/close. Weapon and ability instance classes are found here -- actors that
produce no field rows (DefuserItem, HeavyArmorItem, ...) still appear when they
open a channel.

| Column | Type | Description |
|---|---|---|
| `time_ms` | u32 | Milliseconds since replay start |
| `packet_id` | u32 | Packet sequence number |
| `channel_index` | u32 | Actor channel |
| `actor_net_guid` | u32 | Actor NetGUID |
| `event` | str | `open` / `close` / `dormant` (dormancy is not destruction -- the actor stopped replicating but still exists) |
| `class_path` | str? | Actor class path |
| `archetype_path` | str? | Archetype path (absent for static actors) |
| `spawn_x` / `spawn_y` / `spawn_z` | f32? | Spawn position |
| `spawn_pitch` / `spawn_yaw` / `spawn_roll` | f32? | Spawn rotation |
| `spawn_vx` / `spawn_vy` / `spawn_vz` | f32? | Spawn velocity, world units per second; 0 when the spawn block sent none |

Static actors and `close` rows carry no spatial data (null spawn fields).

### `net_guids.parquet`

| Column | Type | Description |
|---|---|---|
| `net_guid` | u32 | Registered NetGUID |
| `path` | str | Object path |
| `outer_net_guid` | u32? | NetGUID of the containing object |

`outer_net_guid` is the containment chain: walk it from a firing effect's
`FiringState` subobject up to the weapon actor. `actors.parquet` covers only
GUIDs that opened a channel, so it misses subobjects; this table fills the gap.
It is nullable because GUID 0 is the engine's "invalid" sentinel, and folding
"no parent" into 0 would make unknown-parent indistinguishable from
explicitly-invalid.

### `events.parquet`

The timeline the server wrote itself, one row per Event chunk.

| Column | Type | Description |
|---|---|---|
| `id` | str | Event identifier |
| `group` | str | `characterDeath`, `characterUltimateUsed`, `roundStarted`, `spikePlanted`, `spikeDefused`, `spikeExploded`, `switchTeams` ... |
| `metadata` | str | Event metadata, possibly empty |
| `time1` / `time2` | u32 | Header timestamps in milliseconds |
| `payload_size` | i32 | Payload length in bytes |
| `raw_payload` | bytes | Raw payload |
| `word0` / `word1` | u32? | First two payload words |
| `payload_tag` | u32? | Stable group tag, only for an exact known layout |
| `payload_name` | str? | Fixed public `EReplayEventGroup` enum name, only for an exact known layout |
| `payload_seconds` | f32? | Payload time in seconds, only when it agrees with `time1` |

The payload is `[u32 tag][N x u32 words][FString][f32 seconds]` with `N` fixed
per group (CharacterDeath=2, CharacterUltimateUsed / RoundStart / SwitchTeams=1,
SpikePlanted / Defused / Exploded=0, derived as the residual-zero count across
the corpus; the sweep, tags and time bound are in
[the README](../README.md#the-event-chunk----the-servers-own-timeline)). The
nullable overlay is populated atomically only when arity, tag, name and a
1.001 ms time tolerance all match: for `characterDeath`, `(word0, word1)` is
`(killer, killed)`; for `roundStarted`, `word0` is the round number. On any
layout mismatch the overlay stays null and `raw_payload` keeps the original.
The exporter uses `EventValidation::Layout`. Rust gameplay projections use
`Strict`, which also checks the declared size, absence of trailing bytes and
the enum name's terminator.

For payload-validated analytics, a matching group, public enum name or
integer tag selects an event for inspection. All three must agree with
the bytes before a join. The combat report keeps a conflicting death in
`death_events.ndjson` with its physical ordinal and a rejection status.
The kill ledger keeps it unmatched. A conflicting round or spike event
prevents publication of a complete tactical report.

### `partials.parquet`

One row per rejected partial fragment or abandoned accumulator, with its exact
raw bits: preserved evidence, not reconstructed blocks or RPCs, and outside the
block validation numerator. With `--checkpoints` both streams share it.

| Column | Type | Description |
|---|---|---|
| `source` | str | `main` or `checkpoint` |
| `checkpoint_id` | str? | Original checkpoint wire ID; null on main rows. Each checkpoint numbers its packets independently |
| `payload_kind` | str | `current_fragment` (one fragment) or `accumulated_payload` (an assembly buffer) |
| `reason` | str | `PartialPayloadReason` (`crates/vrf-net/src/pipeline/mod.rs`) in snake case, e.g. `missing_initial`, `channel_closed`, `end_of_stream` |
| `source_packet_id` | i32 | Packet of the source bunch |
| `source_payload_bit_offset` | i64 | Bit offset where the source bunch's payload begins within that packet |
| `rejection_packet_id` | i32? | Packet whose event rejected the payload; null for an accumulator still open at the end of the stream (`end_of_stream`) |
| `channel_index` | u32 | Channel |
| `channel_sequence` | i32 | The channel's reliable sequence, or the packet ID for an unreliable partial |
| `open` / `close` / `dormant` / `replication_paused` / `reliable` / `partial` / `partial_initial` / `partial_final` / `has_package_map_exports` / `has_must_be_mapped_guids` | bool | Source bunch header flags |
| `close_reason` | u8 | Source bunch's raw close reason byte |
| `source_payload_bit_count` | i32 | Source bunch's payload size in bits |
| `bit_count` | u64 | Preserved bits |
| `raw_bits` | bytes | The preserved bits; bits past `bit_count` in the last byte are zero |

An accumulator's source columns describe its first fragment while `bit_count`
covers the assembled buffer. Totals are in the export summary (`Partial raw
rows`, `Checkpoint partial raw`) and the manifest (`quality.partial_rows` /
`partial_bits`, and under `quality.checkpoints` `checkpoint_partial_rows` /
`checkpoint_partial_bits`; `quality.checkpoints` is `null` without
`--checkpoints`).

### `checkpoint_fields.parquet`

Each checkpoint table starts with `checkpoint_index` (u32, zero-based chunk
order) and `checkpoint_id` (str, original wire ID). Each snapshot has its own
packet, channel and NetGUID state. Match the checkpoint identity before
joining a GUID. Numeric equality with a main-stream GUID is insufficient.
After these two columns, `checkpoint_fields.parquet` has the full
[fields schema](#fieldsparquet).

### `checkpoint_actors.parquet`

The two checkpoint columns followed by the [actor columns](#actorsparquet).
Opens describe actors observed in that snapshot. They do not establish a
spawn time on the main timeline.

### `checkpoint_net_guids.parquet`

The two checkpoint columns followed by the [registry columns](#net_guidsparquet).
This is the final cache after that snapshot's frame walk. Use
[the declaration tables](#checkpoint-schema-declarations) for the initial
entries, including any later replaced in the cache.

Use the index to join snapshot tables within a replay. Fields and supporting
rows for one index must agree on a nonempty text ID. For example, the armor,
blind, life, force, aim and effect readers stop before publishing a report if
a selected snapshot disagrees with its registry or declarations. The same
ID at two indices still describes two independent snapshots.

### `checkpoint_blocks.parquet`

One row per checkpoint content block, including deletions and blocks with
no fields. The two checkpoint columns are followed by these columns.

| Column | Type | Description |
|---|---|---|
| `block_index` | u32 | Zero-based block within this snapshot |
| `time_ms` / `packet_id` / `channel_index` / `actor_net_guid` | u32 | Packet time, ordinal, channel and actor within this snapshot |
| `object_net_guid` / `class_net_guid` / `outer_net_guid` | u32? | Subobject, header class and effective outer. An absent GUID and a transmitted zero are distinct |
| `has_rep_layout` / `is_actor` / `is_deleted` / `is_stably_named` | bool | Content-block header flags |
| `delete_flags` | u8 | Raw flags, meaningful for a deletion |
| `resolved_group_path` / `group_resolution_source` | str | Selected group or placeholder, and the branch that selected it |
| `group_declared` / `resolution_memo_hit` | bool | Whether the group was declared and whether the lookup reused a cached result |
| `function_count` | u32 | ClassNetCache function count used by the decoder |
| `function_count_source` | str | How the decoder selected the count |
| `actor_archetype_path` / `actor_archetype_outer_path` | str? | Archetype and its outer at resolution time |
| `actor_guid_path` / `class_guid_path` / `object_guid_path` / `object_outer_path` | str? | Available paths at resolution time. A numeric group alone cannot identify an actor class |
| `field_row_start` | u64 | Zero-based physical row in the entire `checkpoint_fields.parquet` file |
| `field_row_count` | u32 | Raw parents and children in this block. Zero means an empty interval |

### Checkpoint schema declarations

Each table starts with the same two checkpoint columns. Join on
`checkpoint_index` and verify the wire ID. The remaining columns preserve
declarations made before each checkpoint frame.

#### `checkpoint_guid_entries.parquet`

| Column | Type | Description |
|---|---|---|
| `ordinal` / `net_guid` / `outer_net_guid` | u32 | Wire order, declared GUID and raw outer including zero |
| `path_is_string` | bool | True for a literal path |
| `literal_path` | str? | Present for a literal |
| `name_index` | u32? | Index among preceding literals for a reference |
| `flags` | u8 | Original flags byte |

#### `checkpoint_export_groups.parquet`

| Column | Type | Description |
|---|---|---|
| `ordinal` / `path_name_index` | u32 | Declaration order and group path index |
| `group_path` | str | Declared path |
| `declared_slots` | u32 | Number of slots including holes |

#### `checkpoint_export_fields.parquet`

| Column | Type | Description |
|---|---|---|
| `group_ordinal` / `path_name_index` | u32 | Declaring group's ordinal and path index |
| `slot` / `handle` / `compatible_checksum` | u32 | Slot in the group, wire handle and property checksum |
| `rendered_name` | str | Parser rendering of the name |
| `exported_flag` / `fname_kind` | u8 | Original export and FName flags |
| `fname_base` | str? | Inline name base |
| `fname_index` | u32? | Hardcoded name index |
| `fname_number` | i32? | Inline name instance number |

GUID entry order is the initial wire order, including entries later overwritten
in the cache (`checkpoint_net_guids.parquet` still describes the cache after the
frame). `path_is_string` selects exactly one of `literal_path` and `name_index`;
`name_index = n` selects literal entry `n` among earlier literal entries of the
same checkpoint, and indexed entries do not append to that table. `flags` keeps
the raw byte (bit meanings unestablished). The public reader's
`CheckpointPathMode::LiteralPathTable` is the default;
`CheckpointPathMode::LegacyDecimal` keeps the earlier decimal rendering on
request. Group ordinals keep declaration order, including groups with no
populated fields, and `declared_slots` plus the populated slots preserve sparse
holes. For an FName, `fname_kind = 0` carries `fname_base` and `fname_number`
and any nonzero kind carries `fname_index` (the opposite polarity of
`path_is_string`); `rendered_name` is the existing parser's rendering beside the
components that tell alike-rendering forms apart.

These are schema and registry observations, not gameplay values or proof of a
numeric group's class; the declaration counts and the writer's row counts are
independently checked against the three files. Algorithm, counters and the
remaining provenance limit: [Checkpoint path resolution](CHECKPOINT_PATH_RESOLUTION.md).

### `manifest.json`

The manifest includes source metadata, ReplayInfo and header fields,
counts, quality counters, players and the final main-stream schema.
`net_field_export_groups` lists populated handles, names and checksums
for each group. The [12.09 example](#inspect) has 500 groups and the
[13.01 reference export](#export-summary) has 475. For earlier declarations see [field declaration chronology](RUST_API.md#field-declaration-chronology).

**Keep the manifest private.** `source_file` can reveal the input path.
`game_specific_data` can contain `playerLoadouts`, including account
identifiers, characters and cosmetics. `timestamp_ticks` counts
100-nanosecond intervals since 0001-01-01 (UE `FDateTime`).

Version fields follow [`inspect --json`](#inspect). `info_network_version`
is the unvalidated ReplayInfo value. Read `header_network_version` for
the validated header value. `engine_network_protocol_version`,
`network_checksum`, `game_network_protocol_version`,
`custom_version_count` and `info_custom_version_count` are separate
fields. `valorant_header_extension` contains the 12.06+ extension text
when it is exactly one NUL-terminated string. It is null for other
encodings and the legacy layout.

`players` summarizes observed PlayerStates, including the Swiftplay alias.

| Field | Description |
|---|---|
| `actor_net_guid` | PlayerState actor NetGUID |
| `subject` | Last captured account subject, or null |
| `character_net_guid` | Last nonzero `SpawnedCharacter`, or null |
| `character_net_guids` | Distinct nonzero `SpawnedCharacter` values, ordered by their last write |

A reconnect can change a player's body. A final pawn alone will miss earlier
movement. Use the [identity timeline](GAMEPLAY_API.md#packet-scoped-body-identity-and-movement)
for time-aware joins. Check for absent or conflicting evidence before
assigning an account. The agent's `characterId` can be shared by players.

#### `quality` -- the completeness accounting

Inspect the main counters and the separate `quality.checkpoints` object
when `--checkpoints` is enabled. A complete export can still report losses.
The four [additional framing measurements](#diag) and optional
[Rust wire observations](RUST_API.md#declaration-checked-wire-values) are
outside this manifest.

| Field | Meaning |
|---|---|
| `content_blocks_lost` | Content blocks whose payload never reached the tables. **Non-zero means the exported tables are missing replicated state.** |
| `unknown_chunks` | Chunks of a type no reader knows, printed as `Unknown chunks:` by `export` and `validate`. |
| `net`, `sink` (and under `checkpoints`) | Flat replication and sink counters, zeros included. Examples include the ten `partial_*` cause counters (`partial_missing_initial` with its `_final`, `_reliable` and `_bits` breakdowns, `partial_overlapping_initial`, `partial_mismatched_continuation`, `partial_non_byte_aligned`, `partial_payload_overrun`, `partial_channel_close`, `partial_resource_limit_failures`) and `fields_emitted` (the `fields.parquet` rows, the `Sink tally` figure). The derived `partial_unclassified_errors` / `partial_overclassified_errors` residuals are not manifest keys: they appear in `diag` JSON and on the `Partial causes:` line. |
| `event_payloads_decoded` | Event payloads whose exact known arity, tag, public enum name and time relation populated the structural overlay. |
| `event_payload_unknown_groups` | Event groups outside that measured vocabulary; their raw payload remains preserved. |
| `event_layout_mismatches` | Known groups that failed any structural guard; all nullable overlay columns remain empty. |
| `movement_skipped_properties`, `movement_skipped_property_bits`, `movement_fast_forward_flags` | In both passes, the first two count unknown properties and their payload bits. The third counts one-bit top-level handle 0 occurrences. |
| `array_leaf_refusals` | Both `sink` blocks and both summary passes report measured array members rejected by their name, checksum, width or overlay, including zero. The corpus checks require zero. See [the leaf rules](DATA.md#structured-array-children). |
| `movement_component_streams`, `movement_component_complete`, `movement_component_errors`, `movement_component_empty` | In each `sink` block: native component attempts, complete decodes, failures and complete empty arrays. Attempts must equal complete decodes plus failures; unsupported bodies count as failures and preserve the whole raw RPC alongside any decoded movement prefix. |
| `movement_component_envelopes`, `movement_component_payload_bytes`, `movement_component_unused_bits` | Valid signed-32-bit native envelopes, their payload bytes and declared unused high bits (outside the logical payload). A valid envelope can still hold an unsupported or malformed body. |
| `movement_component_input_headers`, `movement_component_discrepancy_headers` | Recognized A3 input headers and optional A4 discrepancy headers; only header-only bodies are decoded. They replace the former tail/trailer counters ([migration](NATIVE_MOVEMENT_COMPONENTS.md#counter-and-source-api-migration)). |
| `route_children_*` | In each `sink` block, one required key per measured array route, present even at zero: `player_information`, `tracked_rewards`, `selected_v2`, `kill_data`, `server_active_effects`, `requested_ignore_actors`, `active_blinds`, `projectile_path`, `focus_projectiles` and, since 0.9.0, `visible_character_overrides`, `auth_using_characters`, `spawned_attributes` and, after 0.9.0, `spotted_characters`, `ability_effect_locations`, `actor_list_actors`, `playspace_auth_playspaces`, `attach_children`, `attachment_data_assets`. The original raw parent stays beside the child rows. |
| `active_blinds_empty_trailers`, `visible_character_overrides_empty_trailers`, `focus_projectiles_empty_trailers`, `actor_list_actors_empty_trailers`, `playspace_auth_playspaces_empty_trailers`, `attach_children_empty_trailers`, `attachment_data_assets_empty_trailers` | In each `sink` block: empty deltas of that route whose one trailing zero byte the strict array walker was spared; the parent row keeps it. Printed as `ActiveBlinds trailers:`, `VisibleOverrides trailers:`, `FocusProjectiles trailers:`, `ActorListActors trailers:`, `PlayspaceAuthPlayspaces trailers:`, `AttachChildren trailers:`, `AttachmentDataAssets trailers:` (and `Checkpoint ...`), required even at zero. |
| `ability_effect_locations_empty_trailers` | In each `sink` block: empty `EffectLocations` deltas whose one trailing zero byte was spared (the parent row keeps it). Printed as `EffectLocations trailers:` (`Checkpoint EffectLocations trailers:`), required even at zero; absent from an older executable's output, never read as zero. |
| `focus_projectiles_declaration_refusals`, `actor_list_actors_declaration_refusals`, `playspace_auth_playspaces_declaration_refusals`, `attach_children_declaration_refusals`, `attachment_data_assets_declaration_refusals` | In each `sink` block, these count admitted parent updates with a declaration mismatch. Only the raw parent remains. The log uses `FocusProjectiles refused:`, `ActorListActors refused:`, `PlayspaceAuthPlayspaces refused:`, `AttachChildren refused:`, `AttachmentDataAssets refused:` (and `Checkpoint ...`), required even at zero. See [the routes](DATA.md#structured-array-children). |
| `frame_non_finite_times` | DemoFrames whose time was NaN or infinite (their packets carry 0 ms); `checkpoints.checkpoint_frame_non_finite_times` counts the snapshot frames. Printed as `Frame times:` (`Checkpoint frame times:`), and by `validate`. |
| `checkpoints.checkpoint_trailing_bytes` | Checkpoint bytes no reader consumed (bytes after an archive inside its chunk, archive bytes the Oodle codec never read): the twin of `replay_data_trailing_bytes`. Printed as `Trailing bytes:` under `=== Checkpoints ===` and in `diag --json` as `checkpoint_meta.trailing_bytes`. `verify_build_corpus.py` requires zero in both the manifest and the printed summary. |

Beside `quality`, `dropped_field_exports`, `replaced_export_groups` and
`renamed_field_exports` count net-field exports the cache could not place and
declarations that replaced a group or renamed what later rows mean in the main
stream. `quality.checkpoints` reports the snapshot totals separately as
`checkpoint_dropped_field_exports`, `checkpoint_replaced_export_groups` and
`checkpoint_renamed_field_exports`. All six counts should be zero.

`content_blocks_lost` is `content_block_framing_failures +
malformed_content_blocks + transform_failures + field_stream_failures +
|rpc_stream_failures - unresolved_rpc_payloads_preserved|`, computed by
`NetStats::lost_content_blocks` and shared with `validate`'s summary so the two
cannot drift (more preserved payloads than failures is broken bookkeeping, so it counts
as loss). Read it with the oracle pass rate: `skipped_bits` includes
preserved, uninterpreted streams, so it is not a count of lost payload bits.

---

## 4. Using it as a library

Start with [`ReplayReader`](RUST_API.md) to receive borrowed field, movement,
actor and rejected-partial batches, plus native Event payloads. It uses the CLI's
main-stream decoder and needs no Parquet dependencies; checkpoint callbacks are
opt-in through `ReadOptions` (`export --checkpoints` writes the snapshot
tables). `read_path` reads container chunks from a file, `read(&bytes, ...)`
borrows a snapshot, and `read_bounded` takes finite nonseekable `Read` input
with an explicit byte cap ([contract](RUST_API.md#nonseekable-input-with-an-explicit-byte-cap)).
Callback rows are provisional until the read succeeds, and borrowed slices
cannot outlive the callback. [Optional gameplay helpers](GAMEPLAY_API.md)
project a documented subset of Event chunks and round-phase observations, and a
separate `MainIdentityTimeline` associates bodies and movement while keeping
missing and ambiguous results explicit. The [Rust and Python
recipes](ADOPTION.md#rust-without-parquet) show how to pick the smallest
integration layer. Moving from 0.8.2: [the API migration table](RUST_API.md#migrating-from-082-to-090).

Take only the layer you need. Every crate is `#![forbid(unsafe_code)]`, and
`vrf-bitio` is `no_std` + optional `alloc`.

| Layer | Crate | Feature flags |
|---|---|---|
| Bit reader / UE wire format | `vrf-bitio` | `alloc` (default, enables allocating string readers). Non-test builds always use `no_std` |
| Payload transform (29 builds) | `vrf-transform` | none |
| Container (info/header/chunk/event/checkpoint, Oodle) | `vrf-container` | `oodle` `event` `checkpoint` |
| DemoFrame traversal | `vrf-frame` | none |
| Dynamic schema + GUID cache + checkpoint tables | `vrf-schema` | `checkpoint` |
| Replication (packet/bunch/content block/field) | `vrf-net` | `diagnostics` (kept for compatibility; diagnostics are always on) |
| Field decoder + nested arrays + type overlay + effects | `vrf-decode` | `array` `effect` `overlay` `structs` |
| Movement decoder | `vrf-movement` | none |
| Parquet writer | `vrf-export` | `parquet`, `fields`, `movement`, `actors`, `net-guids`, `events`, `partials`, `checkpoint-context`. Optional `snappy` enables reading that codec when Parquet is present |
| Main/checkpoint reader and CLI | `vrfkit` | `export` (default, adds Parquet and `vrfview-gzip`), `vrfview`, `vrfview-gzip`, `vrfview-browser` |
| Browser WebAssembly worker binding (`@vrfkit/browser`) | `vrfkit-wasm` | none (`vrfkit/vrfview-browser`) |
| Standalone native Python ABI3 SDK (`vrfkit`) | `vrfkit-py` | standalone workspace |
| Standalone panic-safe C ABI v1 library (`libvrfkit_ffi`) | `vrfkit-ffi` | standalone workspace |
| Standalone open-source synthetic `.vrf` E2E & benchmark suite | `vrf-synth-suite` | standalone workspace |
| Standalone deterministic parser boundary & mutation suite | `vrf-resilience-tests` | standalone workspace |

Every enabled Parquet writer compresses with ZSTD. For packages with features,
CI compiles the core-only build and each feature alone, a matrix derived from `cargo
metadata` ([`CONTRIBUTING.md`](../CONTRIBUTING.md#before-you-open-a-pr)).

---

## 5. `tools/` reference

Use Python 3.11+ and install the analysis dependencies with
`python -m pip install -r requirements.txt`. Some checks use only the standard
library. Tools for local native evidence have additional prerequisites.

### Generators

**Never hand-edit the output.** The overlay table `crates/vrf-decode/src/table.rs`
(1,219 + 96 handles) and `equippable_table.py` are not generated: they are
maintained in the repository.

| Script | Produces |
|---|---|
| `apply_type_corrections.py` | Pins measured types in `table.rs` (sets, inserts, sorts, resyncs the length) |
| `extract_checksum_types.py` | `crates/vrf-decode/src/checksum_table.rs`: `compatible_checksum` -> `FieldType`, learned from the fields the overlay table already declares, from an export directory (checksums come from the replay). A write **merges** fresh mappings and stores disputed checksums in the same generated file so narrower runs cannot relearn them. Repeat `--export` to widen the basis. `--check` compares shared entries and requires at least one. CI sets `--min-overlap 375` on the three public fixtures. A committed type changes only on purpose: when a correction retypes a checksum's donors, the merge refuses the disagreement until `--retype CHECKSUM` names it (write mode, real disagreements only) |
| `generate_scoped_types.py` | `crates/vrf-decode/src/scoped_types.rs` from the reviewed `tools/fixtures/scoped_type_evidence.json`; it owns that fixture's layout (write mode rewrites the fixture into it, `--check` fails on any other layout) |

Each `apply_type_corrections.py` pin sets its entry's type, inserting an absent
exact key. A glob pin must match at least one entry. Applying the pins also
removes stale `Raw` masks on the 18 weapon and melee scales so their declared
checksum controls decoding. `--check` fails when
applying would change `table.rs` at all (a type, a missing entry, the order or
the declared length) and prints the difference. CI runs the `--check` line.

```bash
python tools/apply_type_corrections.py           # apply (349 corrections)
python tools/apply_type_corrections.py --check   # fail unless applying changes nothing
```

Those 349 corrections are the live expectation set the script re-verifies.
`ADDITIONS` pins types nothing else declares:
currently 272 of them, each on complete wire evidence (one width on every row
and a value distribution a wrong type cannot produce) or a checksum or
sibling that fixes the type, recorded at its entry under the bar stated above
the list. `check_docs.py` checks both figures.

Scoped types require the exact group, field name and compatible checksum. They
never propagate to an unobserved class alias or globally by checksum, and they
are not checksum donors. Besides the primitives, the fixture accepts
`VectorDouble`, `FTextTree`, `EnumRemainingBits`, `RotationShort`,
`VectorNetQuantize100`, `RepMovementByte`, `RepMovementShort`,
`RepMovementStationary` and `UniqueNetIdRepl`, each with an
independent decoder in `validate_type_evidence.py` (`test_generate_scoped_types.py`
fails on a type name without one). A `RepMovement` entry must also state its
`location_quantization` (`RoundWholeNumber`, `RoundOneDecimal` or
`RoundTwoDecimals`), measured by the
[spawn join](DATA.md#replicatedmovementlocation-is-world-units-at-a-per-class-level)
or [independent coordinates](DATA.md#seven-more-replicatedmovement-classes).
Exact consumption cannot see a wrong level. The Rust test
`every_rep_movement_entry_carries_its_measured_location_level` covers
each declared group. The stationary form rejects every present angle
and accepts only the measured packed zero velocity.

### Validation

| Script | What it watches |
|---|---|
| `validate_corpus.py` | Framing (preserved corpus, top level; `--recursive` for subdirectories), and every replay that still skips bits, most first. A replay with 0 content blocks is an error, an empty corpus exits 2 |
| `validate_metrics_corpus.py` | Keep inputs and pinned summaries outside the work folders and separate from `out/xval_summary.json`. Both sides must contain metric sections. `--expect-exact FILE` requires a nonempty list of distinct metric sections in `always_exact`. Each must match on every replay, including number types (`1` differs from `1.0`). References without a replay are counted. Discovery accepts any case for the `.vrf` suffix and checks files only. An exact `<id>.vrf` wins, and multiple fallback spellings are ambiguous |
| `check_corpus_baseline.py` | Per-build corpus baseline (`--jobs` parallelizes). A `--corpus` that is not a directory exits 2 |
| `check_export_baseline.py` | Checks export counters, row counts, bytes and SHA-256 digests for each file. Compares `Sink tally` fields with `fields.parquet` rows. With `--checkpoints`, [rebuilds checkpoint GUID paths](CHECKPOINT_PATH_RESOLUTION.md#cross-check-against-the-main-stream) and compares them with main-stream declarations. |
| `check_baseline_schemas.py` | All committed baseline schemas, measured SHA-256 hashes, and cross-file replay/counter/table identities |
| `check_decode_errors_corpus.py` | Overlay type errors, struct blob failures, array errors, leaf refusals and decode errors, truncated RPCs, movement failures, unwalked CNC brute-force payloads and native component failures (the zero-required counters of `verify_build_corpus.py`), plus every network loss counter of that audit in the main pass and, with `--checkpoints`, in the checkpoint pass (malformed packets, bunch headers, framing, partial reassembly, reopens, unopened channels, resource limits, unread exports), and envelope/header counter consistency. Preserved RPC payloads, main-pass `RPC suffix bits` and `Checkpoint loss` skipped bits are legitimately nonzero: printed here, never gated. Fails when a work counter behind a gate never moves; gates lacking observed work print as unbacked. Top level; `--recursive` for subdirectories, `--checkpoints` to also decode Checkpoint chunks |
| `corpus_scan.py` | Not a check: the `.vrf` discovery `validate_corpus.py` and `check_decode_errors_corpus.py` share, so the two cannot glob a directory differently without saying so (non-recursive by default) |
| `summary_counters.py` | Not a check: the export summary's counter lines as one table (each pattern anchored on the whole line; a Python test reads every line back out of `summary.rs`) plus the helpers that run vrfkit and resolve, skip or pin a baseline's input; read by `check_export_baseline.py`, `check_decode_errors_corpus.py` and `verify_build_corpus.py` |
| `domain_lifetimes.py` | Tracks actor lifetimes across dormancy and channel changes. A wake continues an existing lifetime. |
| `domain_report.py` | Builds extractor receipts from transitive local imports and checks that summaries include every recorded counter. |
| `export_scan.py` | Not a check: the export discovery that names the staging and backup directories an interrupted `vrfkit export` leaves ([section 2](#if-an-export-is-interrupted)), so no tool counts one as an export |
| `check_component_remaps.py` | Checks component remaps against an export and lists unclaimed RepLayout and ClassNetCache names separately. Use `--verbose` to compare candidate renames. Both this check and entry survival refuse unknown remap kinds, repeated leaf/kind pairs and unreadable entries. A broken pair or invalid Rust table exits 1. Missing `fields.parquet` exits 2. Re-derive a pair with `extract_component_classes` ([below](#reading-the-installed-game)) |
| `check_checksum_types.py` | Whether each overlay type hashes to the replay's own `compatible_checksum`: recomputes Unreal's checksum from the C++ type vrfkit decodes and sorts every typed identity into match / mismatch / untestable (enums, object references of an unknown class and members whose parent checksum is unknown are untestable, never a match), and checks every `checksum_table.rs` checksum under the names that carry it. Needs only manifests (`--export`, or `--corpus`). A mismatch kept on purpose is listed with reason and evidence in `tools/fixtures/checksum_types_expected.json` by exact shape; exit 1 on an unlisted mismatch or a listed item that applies but covers nothing (STALE), 2 on a malformed list. `--corpus` also lists directories left without a manifest. Method and limits: [CHECKSUM_TYPES.md](CHECKSUM_TYPES.md) |
| `check_entry_survival.py` | Whether every name-keyed entry (`table.rs`, `scoped_types.rs`, `checksum_table.rs`, the measured array routes, component-remap targets, group aliases) is still declared build after build, from the manifests and checkpoint declaration tables of a directory of exports. Separates a field a group stopped declaring, a group that moved (naming the successor and whether its field is still typed) and a class nobody used, judging each absence by the chance it is sampling so a three-replay build cannot fail it; a run with no build large enough to judge exits 2. `--region {global,china}` keeps regional lineages apart. Fails on an evidenced loss neither still typed nor listed with its reason in `tools/fixtures/entry_survival_expected.json`; counts the listed items that matched, went stale, do not apply or belong to another region, and child directories holding tables but no manifest. Run it on every new build ([section 7](#checking-a-new-build-still-matches-every-entry)) |
| `check_rep_movement_levels.py` | Each class's `ReplicatedMovement` location level from the first update joined to its spawn ([DATA.md](DATA.md#replicatedmovementlocation-is-world-units-at-a-per-class-level)), a speed check and the rotator width that consumes each row. Exits 1 when a typed class measures another level, no clean level, an unconsumed row or a row with no typed value; 2 on no `ReplicatedMovement` row. The summary counts absent classes and classes without a usable spawn join. `--require-all` fails on both, except for missing joins on the three Paprika classes covered separately below |
| `check_paprika_movement.py` | Cross-checks the three Paprika classes whose first movement cannot be joined to their own spawn. Takes the same export roots. Use `anchor_1` for the final sample and `segment_1` for an indicator between the last two moving samples. `--checkpoints` includes snapshot proxy spawns. `--compare-typed` checks the exact whole-unit rendering. `--require-all` requires width and world-space evidence for every class. Exits 1 on an `anchor_unmatched` that `anchor_bracketed` does not account for. See [the movement evidence](DATA.md#seven-more-replicatedmovement-classes) |
| `check_spawn_rotations.py` | Tests both movement encodings against independently sent spawn angles, position and velocity. Takes one or more export roots. Defaults to Cable underhand NetToss. Use `--group <full-class-path>` for another class or `--compare-typed` to check its rendering |
| `check_unique_ids.py` | `--export-dir <checkpoint-export>` checks the measured Riot `UniqueId` form, PlayerState subject witnesses and distinct observer cases in both streams. Exits 1 when a listed player has no verified `UniqueId` in the main stream (`unverified_players`). Only counters are printed. Keep the source export private |
| [`check_connection_status.py`](CONNECTIONS.md) | `--export-dir <checkpoint-export>` checks raw arrays, typed children, players and owner views against team and event records. It prints counts only. |
| [Connection readers](CONNECTIONS.md#read-an-original-array) | `connection_windows.py` reads parent bits. `connection_children.py` checks expanded copies. `connection_scope.py` verifies identities and controllers. `connection_history.py` compares sparse writes to snapshots. `connection_events.py` compares roster changes and AFK flags to independent events. |
| [Connection changes](CONNECTIONS.md#reconstruct-changes-without-checkpoints) | `extract_connection_changes.py --export-dir <export> --out-dir <changes>` writes `changes.ndjson`. `connection_votes.py` looks up the owner and slot histories. `connection_changes.py` retains conflicts and `connection_predictions.py` checks the predictions against separate snapshots. `connection_controllers.py` compares assignments with owner views in [`controllers.ndjson`](CONNECTIONS.md#compare-controller-assignments). |
| `checksum_model.py` | Computes the compatible checksum for a property spelling and checks agreement between sibling properties. `check_checksum_types.py` uses it to classify declared identities. |
| `entry_catalog.py` | Reads overlay entries, remaps and measured routes for `check_entry_survival.py`. It matches declarations within each build and keeps regional releases distinct. |
| `doc_claims.py` | Checks the documented build matrix, transform case counts, table sizes and platform-specific test counts for `check_docs.py`. |
| `overlay_mirror.py` | Not a check: the Python mirror of the overlay shared by `check_checksum_types.py` and `check_entry_survival.py`. It parses `table.rs`, the generated `scoped_types.rs` and `checksum_table.rs` and the `overlay.rs` constants, refuses any table that does not parse whole, and follows `overlay::resolve_entry`'s order |
| `check_metrics_baseline.py` | Round, score and K/D/A invariants and pinned values using a separate valplay checkout |
| `compare_combat_report.py` | Value multisets for ten combat-report path shapes used as metrics inputs |
| `compare_rpc_params.py` | RPC parameters and records against the C# export, with its listed expected differences |
| `compare_with_csharp.py` | Same-input C# comparison with matching count units and unique packet/character/movement-time joins. `--out` writes the report outside the export directory (omitting it writes `comparison_report.txt` inside, which makes a later `vrfkit export --out` refuse that directory). Unknown and ambiguous matches stay explicit, and rows with a non-finite value are counted and left out of the statistic; exit 0 is report coverage, not value equality, 1 means a comparison measured nothing and 2 bad input or an unwritable report ([scope](REFERENCE_COMPARISON.md)) |
| `compare_movement_provenance.py` | Gates complete latest-update correspondence on actual initial-packet, actor/object/channel and wire update identities: unique groups, contiguous move counts, exact scalar and f32-bit parity; aggregates only ([MOVEMENT_COMPARISON.md](MOVEMENT_COMPARISON.md)) |
| `movement_wire.py` | Checks the `movement_wire` Rust example against every main movement column and the final counters before publication ([movement inputs](MOVEMENT_INPUTS.md)) |
| `extract_movement_inputs.py` | Add a [main movement companion](MOVEMENT_INPUTS.md), individual posture and mode witnesses, slide cues and flagged positions with the original replay and a trusted local `movement_wire` executable |
| `movement_controls.py`, `movement_timeline.py` | Check controller declarations, direction intervals and actor lifetimes, then compare individual field writes between movement packets |
| `movement_cues.py`, `movement_cue_routes.py` | Check one-shot and continuous effect containers, clock offsets and explicit recipient managers |
| `check_effect_decoder.py` | Effect decoder (12 cases), run by `tools/tests/test_check_effect_decoder.py`; no command line of its own |
| `check_ascii.py` | Rust source ASCII sweep |
| `audit_release_hygiene.py` | Scan Git-tracked files for identifiers, secrets, client dumps and stray artifacts. Verify Apache-2.0, vendored notices and the locked registry inventory. Add `--check-graph` to compare the two default CLI dependency trees with Cargo. |
| `check_docs.py` | Repository links, source references, registered builds, tables and test counts. See below |
| `atomic_io.py` | Internal containment, recursive-removal, atomic-replacement, streamed JSON and Parquet-CLI helpers shared by mutating tools |

`validate_corpus.py` and `check_decode_errors_corpus.py` print a `corpus scope:`
line before work, stating how many `.vrf` files were found, whether the scan was
recursive and how many more sit in excluded subdirectories (`0 excluded` prints
too) and how many linked directories it did not follow; pass `--recursive` on
both when they must agree on a wider corpus. `export_replays.py` prints the same
line for its top-level scan.

`check_docs.py` checks the tool and crate lists, Markdown links and anchors,
tracked source references into `docs/` and selected numerical claims. It
checks registered builds, reference export sizes, overlay counters, version
labels, transform evidence and measured route counts against repository data.
It rejects Hangul and U+FFFD in the checked documents. The full run compares
host test counts. The fast run checks consistency without running tests.
Neither mode repeats the historical replay or benchmark measurements.

```bash
python tools/check_docs.py           # also runs the test suites to compare counts
python tools/check_docs.py --fast    # skip the count comparison
```

### Reading the installed game

`tools/extract_component_classes/` is a workspace member Rust tool that lists the
class of every component template in an installed game's IoStore containers,
which is where `KNOWN_SUBOBJECT_CLASS_PATHS` in
`crates/vrfkit/src/sink/paths.rs` comes from. It opens the files read-only,
shares them with every other handle, and writes only the requested listing.
Use a regular file outside the input Paks tree for `--out`. The extractor
resolves the parent, rejects links at the file name, and publishes by
renaming a completed temporary file in that directory. Set `VALORANT_DIR`
to the installation directory containing `live`.

```bash
cargo +1.86.0 build --release -p extract-component-classes --locked
target/release/extract-component-classes \
    "$VALORANT_DIR/live/ShooterGame/Content/Paks" --out classes.tsv
# one lookup, JSON with provenance and every counter:
target/release/extract-component-classes \
    "$VALORANT_DIR/live/ShooterGame/Content/Paks" --format json --name ZoomStateMachine
```

One row per component template, sorted: `instance` (the name the replay sends),
`kind` (`gen_variable` for a Blueprint-added component, `cdo_subobject` for one
the C++ class creates), `class`, `class_kind` (`script_import`,
`package_import` for a Blueprint class, or an `_unresolved` form),
`native_class` (the first `/Script` ancestor), `asset`, `export`, `outer`,
`class_ref` and `container`. `--kind` keeps one shape and `--name` (repeatable)
keeps named instances and reports the ones not found. Anything unresolvable
prints as `?`.

The summary goes to stderr with every counter, zeros included (among them
`indexed_files_dropped`) and each container's id, size and modification time
(`ucas_modified_unix` in JSON); an unreadable size or time is `?` (`null` in
JSON). `containers_failed` counts unreadable non-global containers. Exit 0
means the extractor read the blocks needed for the selected package headers
and every self-check held (each rebuilt script path hashes to the stored index, each
package name to its chunk id); 1 means something could not be read or a check
failed (readable rows are still written); 2 is a usage or setup error. The
legacy `.pak` files have encrypted indexes and are not read; the summary lists
them. Procedure and limits: [DATA.md](DATA.md#reading-component-classes-out-of-the-game).

### Unresolved payload and observation audits

`summarize_unresolved_fields.py` inventories rows with all four value columns
null, grouped by main/checkpoint table, build, exact group, name and checksum,
reporting occurrences, declared and preserved bit sums, missing nonempty
payloads, zero-bit markers and affected exports. Raw parents can contain
already decoded children. Each worker combines repeated keys in bounded Arrow
batches and spills to a private SQLite shard. The catalog lists an export
once per key while retaining every physical occurrence.

Both this catalog and `summarize_value_coverage.py` omit an export from the
totals if required columns repeat, or if a file changes or appears during
the scan. The report identifies that export under `errors`, sets `complete`
to false and exits 1. Catalog paths and field names must be text or null.
A populated checksum must fit an unsigned 32-bit integer.

```bash
python tools/summarize_unresolved_fields.py out/exports --output-dir out/raw-audit --jobs 12
python tools/generate_scoped_types.py --check
```

`extract_match_observations.py` gives each ammo decrease
`weapon_rpc_within_300ms` (how many weapon-scoped continuous-effect RPCs on the
magazine's outer NetGUID lie within 300 ms, tallied with zeros); it does not
classify the RPC as a shot.

### Reading preserved windows

Start with a `vrfkit export` made with `--checkpoints`. The action, plain
hold and item sequence readers also accept a main-only export. For item
sequences, choose one of the [15 builds with controller captures](INPUT_EVENTS.md#slots-and-item-references)
and check the capture declarations. Earlier builds through 12.07 lack
that layout. The examples below use `match-export` as the input directory.
For levitation and hold interactions, omit `--with-effects` to skip the
additional effects analysis. Give each command its own **new** output directory outside the
export. The commands publish NDJSON and a receipt with input and output
hashes. A rejected window stays available for inspection, and the command
returns nonzero. Check the receipt even when the process succeeds. A replay
can lack a stream or a particular kind of actor entirely.

```bash
python tools/extract_gameplay_effects.py --export-dir match-export --out-dir effects
python tools/extract_cast_effects.py --export-dir match-export --out-dir casts
python tools/extract_patch_effects.py --export-dir match-export --out-dir patches
python tools/extract_patch_geometry.py --export-dir match-export --out-dir geometry
python tools/extract_cellular_patches.py --export-dir match-export --out-dir cellular
python tools/extract_levitation.py --export-dir match-export --out-dir lift --with-effects
python tools/extract_input_actions.py --export-dir match-export --out-dir actions
python tools/extract_item_sequences.py --export-dir match-export --out-dir sequences
python tools/extract_slot_modifiers.py --export-dir match-export --out-dir modifiers
python tools/extract_hold_interactions.py --export-dir match-export --out-dir holds --with-effects
python tools/extract_recovered_rpcs.py --export-dir match-export --out-dir calls
```

| Reader | What to open |
|---|---|
| [Gameplay effects](GAS_AND_PATCHVOLUME_INVESTIGATION.md) | `windows.ndjson` contains changes and deletions from six routes. `histories.ndjson` follows replication IDs within a main-stream actor and component. `gameplay_effects.py` checks the item layout. `replication_schema.py` keeps checkpoint declarations and registries separate |
| [Cast effects](GAS_AND_PATCHVOLUME_INVESTIGATION.md) | `contexts.ndjson` links effects to unique quantized cast locations with owner, inventory and round evidence. `casts.ndjson`, `state.ndjson`, `map_points.ndjson` and `map_windows.ndjson` retain the supporting observations. `effect_casts.py` requires causer lifetimes to cover each update in both packet and time order. Owner and inventory writes must fall inside the writing actor's lifetime and match its current channel where exported. `effect_links.py` records raw reference writes |
| [Patch effects](PATCH_GEOMETRY.md) | `patches.ndjson` and `observations.ndjson` relate direct effect and damage causers to ground cells and preceding movement. `patch_effects.py` measures the geometry. Both source reports are included |
| [Patch geometry](PATCH_GEOMETRY.md) | `prefix.ndjson` keeps component writes, `components.ndjson` compares counts and fitted grids and `fragments.ndjson` links replacement items and point distances to `ground/` records. `patch_components.py` reads the two prefix routes. `patch_profile.py` checks counts and timing. `patch_fragments.py` follows both item IDs. `patch_geometry.py` and `fragment_paths.py` compare vertices and paths across the component's full history |
| [Cellular patches](CELLULAR_PATCHES.md) | `cellular_stream.py` selects calls. `cellular_grid.py` and `cellular_neighbors.py` produce `grids.ndjson`, including explicit invalid grids. `cellular_footsteps.py` and `cellular_activity.py` link `pulses.ndjson` and `footsteps.ndjson` to patch references, movement samples and gameplay-effect observations in `causers.ndjson` |
| [Paprika levitation](LEVITATION.md) | `zones.ndjson` and `pickups.ndjson` link casts, character positions, forces and item transfers. `levitation.py` reads the two arrays. `levitation_tracks.py`, `levitation_force.py` and `levitation_items.py` check actor tracks, force lifetimes and reciprocal ownership. `--with-effects` adds the buff histories |
| [Input actions](INPUT_EVENTS.md) | `actions.ndjson` keeps both parameter rows and the preceding player, character and slot evidence. `input_event.py` reads each variant. `input_releases.py` marks contiguous release batches and writes their ranges to `release_batches.ndjson` |
| [Item sequences](INPUT_EVENTS.md#item-sequences) | `runs.ndjson` groups repeated tag-4 inputs per character. `input_item_runs.py` retains the next input, `input_equipment.py` finds the surrounding inventory writes and `input_item_evidence.py` compares both trailer values with inventory, round and death evidence |
| [Slot modifiers](INPUT_EVENTS.md) | `modifiers.ndjson` contains target slots and observed compatibility values in both streams. `inventory_slots.py` also tracks sparse slot contents for the action and cast readers |
| [Hold interactions](INPUT_EVENTS.md) | `users.ndjson` and `holds.ndjson` follow starts, clock changes and clears. `hold_interactions.py` checks user, target and progress values. `--with-effects` includes an effects report and same-tick buff observations |
| [Recovered RPCs](RECOVERED_RPCS.md) | `calls.ndjson` contains raw windows with parameter bit ranges or a rejection. `rpc_signatures.py` selects candidate declarations and `recovered_rpcs.py` checks the call grammar |

The same evidence can occur in several reports. For example, a nested
`effects/` report repeats the gameplay effects that the parent joins to its
observations. Use the population and zero-based physical row ordinal within
the same export to find the source. Keep output private like the export.

### Tactical engagements and match reports

From a main-stream export, run one of the following commands. The match
report includes every engagement file, so there is no need to run both.
Use a new directory outside the export.

```bash
python tools/match_report.py --export-dir match-export --out-dir match-report
python tools/extract_engagements.py --export-dir match-export --out-dir engagements
```

For a quick review, open `match-report/match.json`. Start with `coverage`.
In schema v1, `played_rounds` counts **starts**, including `started_awards`
and `unknown_results`. The legacy `teams` totals use those starts. For
completed results, use `confirmed_teams` and divide `played_round_wins`
by `confirmed_played_rounds` only when that count is positive.
`started_rounds` equals `confirmed_played_rounds + started_awards + unknown_results`.
`score_awards` includes awards with and without starts. `awarded_unplayed`
counts awards without starts. Compare `opening_kills` with `opening_wins`,
`plants` with `plant_wins` and check `retakes` within the same population.
A retake here requires a defender win and a defuse event after the plant.
Use `attack_rounds` and `defense_rounds` for side splits. Compare
`retakes` with `plants_faced` and `retakes_outnumbered` with
`plants_faced_outnumbered`. Compare `plant_wins_outnumbered` with
`plants_outnumbered` on attack. Outnumbered means strictly fewer
observed bodies at plant. The report omits unknown lineups from those
splits. Inspect `known_plant_lineups` and `unknown_plant_lineups` first.

For a cross-round worksheet, read the Parquet tables directly.

```python
from pathlib import Path

import pyarrow.parquet as pq

root = Path("match-report")
players = pq.read_table(root / "players.parquet")
print(players.select(["player_state_net_guid", "team", "opening_kills",
                      "trades", "blind_assists", "score_per_confirmed_round"]))
rows = pq.read_table(root / "player_rounds.parquet")
print(rows.filter(rows["confirmed_team_won"]).select(["round_number", "player_state_net_guid",
                                           "role", "live_enemy_kills", "traded_deaths"]))
```

To review opening kills that drew a verifiable reply, select rounds with
an identified player credited for the trade.

```python
import pyarrow.compute as pc

rounds = pq.read_table(root / "rounds.parquet")
confirmed = rounds.filter(rounds["has_played_result"])
answered = confirmed.filter(pc.is_valid(confirmed["opening_trade_player"]))
print(answered.select(["round_number", "first_contact_pair_opened",
                       "opening_killer", "opening_victim", "opening_trade_player",
                       "opening_trade_delay_ms", "confirmed_opening_team_won"]))
```

`openers_traded` counts a team's opening killers who were then traded.
`opening_trades` credits the replying player and `traded_opening_deaths`
credits the teammate whose death they answered. `first_damager_openings`
counts opening kills by the first damager against that first target.

| File | Unit and fields to inspect |
|---|---|
| `players.parquet` | One row per observed PlayerState. `last_kills`, `last_deaths`, `last_assists` and `last_score` are the last published counter values, with their field ordinals. Missing writes are null. `score_per_played_round` uses starts. `score_per_confirmed_round` uses confirmed rounds |
| `player_rounds.parquet` | One row per observed PlayerState and round start. Use `has_played_result` for confirmed rows. Team, role and body are sampled at buy end. Numeric observations include first contacts, positive enemy damage taken by targets, openings, trades, deaths answered by a trade, corroborated assists, wall and post-plant kills, last-player windows, clutch awards and penalized rounds |
| `rounds.parquet` | Round start, result, team roles, objective times, `attackers_at_plant`, `defenders_at_plant`, `plant_lineup_gap`, first contact, opening and reply, aggregate kills and deaths, trades, clutch subject, gaps, transition parameters, and the union of explicitly listed penalized players |
| `rounds.ndjson` | Detailed round evidence including start and objective event ordinals, buy-end roster links, life changes, last-player intervals and gap reasons, ceremony, penalty updates and transition to this round |
| `contacts.ndjson` | One body damage call, including nonfatal calls. Follow `damage_row_ordinal` to the first physical field row. Fatal rows list candidate death events, kill updates, notifications, alarms and assist reports |
| `trades.ndjson` | One credited reply. Join `first_damage_row_ordinal` and `reply_damage_row_ordinal` to contacts. `delay_ms` uses the two death event clocks |
| `ultimate_events.ndjson` | One validated `characterUltimateUsed` event. Compare `word0` and `candidate_start_rows` with the flag evidence. A unique link carries `start_row_ordinal` and signed `event_minus_write_ms` |
| `signals.ndjson` | Physical ranges of phase calls, round transitions, kill notifications, death sightings, score references, score writes, clutch signals and `bUltimateActive` writes. A nullable `damage_row_ordinal` on a notification or alarm links only a unique match |
| `scoreboard.ndjson` | Each counter write compared with the observed marks through that row. A null score ordinal identifies a tail after the last write |
| `rejections.ndjson` | Source, failure reason and zero-based physical row or event ordinal. Any rejection withholds the derived files' contents and makes the command exit 1 |

Compare `live_ultimate_true_runs`, `live_ultimate_rises` and
`live_ultimate_matches` across all three Parquet tables. For example,
find rounds with more events than unique player flag matches.

```python
unpaired = rounds.filter(pc.greater(rounds["live_ultimate_events"],
                                    rounds["live_ultimate_matches"]))
print(unpaired.select(["round_number", "live_ultimate_events",
                       "live_ultimate_true_runs", "live_ultimate_matches"]))
```

A first true write is already active when observed. It contributes to
`ultimate_initial_true` and can match an event. Only a previous false
write qualifies it as a rise. Inspect `ultimate_outside_live`,
`ultimate_unknown_body`, `ultimate_missing_event`,
`ambiguous_ultimate_starts` and `unpaired_ultimate_events` before drawing
conclusions. A player can have no observed flag despite a recorded event.

The JSON player and round arrays match the corresponding Parquet rows.
NetGUIDs are local to this export. Counts are observations, including zero
when a stream has no qualifying records. Check `rounds_without_combat`,
`incomplete_live_window`, `missing_buy_lineup`, `unresolved_openings`,
`last_player_unknown`, `unresolved_clutch_player` and the scoreboard losses
before comparing matches. A late damage call can leave a live death out
of the kill sequence. Inspect `late_damage_for_live_death` and the round's
`unlinked_live_death` flag. For a trade review, compare `ambiguous_replies`,
`reply_unknown_team` and `reply_life_break`. `receipt.json` gives zero-inclusive counts, source
and participant counts, rejection reasons, hashes of all five inputs before
and after the scan, every local Python dependency and every output. A bad
event clock, failed consistency check, changed input or I/O failure leaves
the destination unpublished.

The shared `match_context.py` selects team, life and signal rows while reading
combat. A bounded buffer falls back to a fresh scan when necessary.
`tactical_signals.py` verifies the wire declarations and array contents.
`engagement_evidence.py` joins independent calls, events and report entries.
`tactical_rounds.py` handles ties, trade clocks and life changes.
`tactical_ultimates.py` checks the event and flag evidence in both directions. See
[the evidence rules](DATA.md#tactical-engagements) before aggregating.

### Following state changes

See [comparing replay observations](REPLAY_EVIDENCE.md) for corpus counts,
alternative explanations and examples of how to check a match.

The following readers use the same `--export-dir <export> --out-dir <new-dir>`
arguments. Armor and force modules require a checkpoint export. Aim targets,
effect states, ability resources, smoke aim, blinds and life histories read
the main stream by default. Give any of these `--with-checkpoints` to read snapshots as
well. A snapshot can corroborate an earlier observation. Its contents
never advance a main-stream history.

For example, to examine a heal, start with the cast's target updates in
`changes.ndjson`. Follow the call references in `heals.ndjson` into
`health/calls.ndjson`. That file records what was sent even if a player,
cast or section could not be linked. Use `health/balances.ndjson` to check
the section, and `clocks.ndjson` to look up a sampled game time.

```bash
python tools/extract_ability_outcomes.py --export-dir match-export --out-dir outcomes
python tools/extract_effect_states.py --export-dir match-export --out-dir timeline --with-checkpoints
python tools/extract_aim_targets.py --export-dir match-export --out-dir targets --with-checkpoints
python tools/extract_ability_resources.py --export-dir match-export --out-dir resources --with-checkpoints
python tools/extract_smoke_aim.py --export-dir match-export --out-dir smokes --with-checkpoints
python tools/extract_blinds.py --export-dir match-export --out-dir blinds --with-checkpoints
python tools/extract_lives.py --export-dir match-export --out-dir lives --with-checkpoints
python tools/extract_round_participants.py --export-dir match-export --out-dir participants --with-checkpoints
python tools/extract_respawn_counts.py --export-dir match-export --out-dir respawn-counts
```

For a checkpoint export, use
[`extract_respawn_counts.py`](LIVES.md#compare-the-character-counter-at-a-checkpoint)
to compare each transmitted character counter with the earlier reset calls
and a separate inventory property. Look for `reset_disagreements` and
`inventory_disagreements` in the receipt, then follow the ordinals in
`snapshots.ndjson`. The command requires the checkpoint tables.

For round penalties, open `participants/updates.ndjson`. Each line identifies
one `RoundParticipantsInfos` field by physical row ordinal. In `changes`, a
zero-based `round` points to the original `roundStarted` event. A later write
can update several earlier rounds at once. A null `penalized_players` means
this update omitted the list. An empty list means an explicit empty write.
Use only rows with a null `checkpoint_index` to count main-stream writes.
Deduplicate by round and PlayerState NetGUID to count distinct observations.
The replay gives no reason for the penalty.

Omit `--with-checkpoints` for a main-only export. When enabled, the command
checks snapshot declarations and actor channels independently. A snapshot
can contain a reference before its main write. `snapshot_before_main` counts
those references. A malformed parent contributes no changes. A rejection or
a missing round number makes the command exit 1 with diagnostics in
`receipt.json`.

For a smoke release, start with `releases.ndjson` and follow its
`physical_row_ordinal` to `release_row` in `aim.ndjson`. Use the first
matching placement's parent and lag to see when a location became
observable. Use `projectile_net_guid` and `zone_net_guid` to follow the
flight and deployment. The smoke command includes the whole resource
report under `resources/`, so it needs just one invocation.

| Script | Where to start in the report |
|---|---|
| [`extract_blinds.py`](BLINDS.md) | `entries.ndjson` for the source, target, lifetime, duration and motion of each blind. `bursts.ndjson` compares actor cues with recipient counts |
| [`extract_lives.py`](LIVES.md) | `calls.ndjson` for resets, revivals and temporary deaths. `damage.ndjson` checks both life numbers. `episodes.ndjson` groups temporary calls by body and ultimate time |
| `extract_health.py` | `calls.ndjson` for damage, healing, decay and section changes, `links.ndjson` for sources, `balances.ndjson` and `intervals.ndjson` for consecutive section observations |
| `extract_ability_outcomes.py` | `casts.ndjson` and `changes.ndjson` for sparse ability statistics, `heals.ndjson` for target totals compared with ordered heal calls. Includes the health report |
| `extract_ability_resources.py` | `resources.ndjson` for signed counter changes and cooldown writes, `spending.ndjson` for both cast clocks, `placements.ndjson` for successive cast locations and `cooldowns.ndjson` for renewals and gains. Check `snapshots.ndjson` and `missing.ndjson` together |
| `extract_smoke_aim.py` | `states.ndjson` and `controls.ndjson` for Wraith and Mage targeting and input observations, `steps.ndjson` for charge coordinates, `paths.ndjson` for motion residuals and `shields.ndjson` for reactivation and timing |
| `extract_combat.py` | `damage.ndjson` for point and base damage, `comparisons.ndjson` for both combat reports (unknown wall penetration and unreliable counter deltas stay null, with `unknown_row_ordinals` and `decreased_row_ordinals` on each side). `self_booked_pairs` counts possible duplicate comparison rows where the reports credit the victim. Use `deaths.ndjson` and `scores.ndjson` for independent kill, assist and scoreboard evidence |
| `extract_firing.py` | `shots.ndjson` for firing commands, equipment, button and movement evidence. `points.ndjson` retains the damage-side alternatives even for an ambiguous match |
| `extract_armor.py` | `ownership.ndjson` for transfers, `changes.ndjson` for section life, `pool_steps.ndjson` and `markers.ndjson` for plasma regeneration, depletion and break observations |
| `extract_force_modules.py` | `handles.ndjson` for applications, removals and cleanup, `damage.ndjson` for tagging and death, `ropes.ndjson` and `rope_evidence.ndjson` for predicted movement and corroborating inputs, plays and effects |
| `extract_movement_effects.py` | `effects.ndjson` for footsteps and jumps, with emitting actors, nearby movement and input observations. Rejected calls, corrupt input evidence and invalid equipment writes each cause exit 1. Missing corroboration is allowed. Hearing range is unknown |
| `extract_continuous_effects.py` | `commands.ndjson` and `links.ndjson` for component play and stop calls, `reloads.ndjson` for ammunition transfers and `beam.ndjson` for changes around kills |
| `extract_effect_states.py` | `commands.ndjson`, `snapshots.ndjson` and `links.ndjson` for manager and controller effects and updates. `custody.ndjson` follows items. `charges.ndjson`, `plants.ndjson`, `attempts.ndjson`, `signals.ndjson` and `pings.ndjson` contain comparisons with other streams. For Breach, a nine-bit `SetSizeFromCharge` marker omits the percentage. Only an explicit `ChargePercent` argument supplies one |
| [`extract_aim_targets.py`](REPLAY_EVIDENCE.md#follow-a-reusable-id) | `registrations.ndjson` for attachments and transmitted target IDs, `allocations.ndjson` for ID reuse, `ticks.ndjson` for ID sets at the same millisecond and `snapshots.ndjson` for independent checkpoint comparisons |

The libraries behind these commands can help when investigating a rejected
record. Start with the module that reads the window, then check which
observations were available before it.

| Question | Implementation |
|---|---|
| Which life is this? | `life_stream.py` selects candidates. `life_calls.py` reads resets and revivals, `life_motion.py` checks poses and `life_history.py` counts prior resets. `life_snapshots.py` checks saved counters |
| Was there a revival or a temporary death? | `life_links.py` connects `life_events.py` and `life_reports.py` evidence. `temporary_signatures.py`, `temporary_deaths.py` and `temporary_sections.py` read nested responses. `life_damage.py` checks separate damage calls |
| Did a form affect a charge limit? | `resource_respawns.py` checks life numbers, `resource_forms.py` tracks post-death actors and `resource_boundaries.py` identifies mixed checkpoint comparisons |
| When was the blind active? | `blind_manager.py` reads sparse writes. `blind_history.py` follows identities across slots. `blind_populations.py` separates checkpoint histories. `blind_effects.py` matches play and stop calls |
| Who received the blind? | `blind_assets.py` checks paths. `blind_sources.py` and `blind_targets.py` follow actors. `blind_cues.py` and `blind_bursts.py` compare cues with recipients. `blind_casts.py` checks cast statistics, `blind_motion.py` and `blind_geometry.py` compare observed duration with movement |
| What did the damage call contain? | `combat_stream.py` selects complete candidate calls. `damage_calls.py` reads the parameters and `damage_arrays.py` checks the life changes and assists. `combat_actors.py` follows reciprocal body and controller references |
| How were kills attributed? | `combat_reports.py` verifies expanded report rows against the parent. `combat_history.py` applies sparse updates. `combat_compare.py` compares both players' totals. `combat_kills.py` and `combat_scores.py` check kill credit, assistants, events and score changes |
| Which shots could have hit? | `firing_geometry.py` compares directions and impacts, `firing_motion.py` compares views and origins, and `firing_context.py` follows equipment, ammunition, input and burst sequences |
| Which section changed? | `health_calls.py` reads whole calls. `health_sources.py` checks source evidence. `health_history.py` compares successive balances. `armor_wire.py` reads armor fields, `armor_history.py` tracks ownership and `armor_sections.py` selects the corresponding damage-array element |
| Which cast changed? | `ability_stream.py` gathers the observations. `ability_updates.py` verifies the arrays, `ability_history.py` replays changes and `ability_views.py` attaches prior evidence. `ability_bindings.py` checks rounds and slots. `ability_totals.py` and `ability_healing.py` compare ordered call prefixes to target counters |
| Which resource changed? | `ability_resources.py` verifies the component owner and declaration, then checks each purchase, amount, targeting and cooldown write. Undeclared Nox wall words stay separate from named counters |
| What coincided with the change? | `resource_stream.py` selects the rows. `resource_history.py` compares snapshots in both directions. `resource_links.py` checks earlier inventory and owner evidence, deaths and scores. `resource_timing.py` compares two cast clocks and `resource_intervals.py` follows cooldown timestamps |
| How was a smoke placed? | `smoke_stream.py` selects movement and state witnesses. `smoke_fields.py` checks their wire values, `smoke_links.py` pairs the targeting machines, `smoke_inputs.py` checks controller edges and `smoke_steps.py` recovers charge coordinates. `smoke_flights.py` links actors independently of location. `smoke_aim.py` compares the observed placements using the models in `smoke_geometry.py` |
| Which time was sampled? | `phase_clocks.py` pairs controller and game-state phase changes and separates repeats. `phase_samples.py` compares timestamps to game clocks observed at the same tick |
| Did a force persist? | `force_modules.py` reads both array formats and the calls. `force_tracks.py` checks handle lifetimes and replacements. `force_motion.py`, `force_damage.py` and `rope_evidence.py` check movement, damage and rope evidence independently |
| Which actor emitted a sound or registered a target? | `movement_effects.py` checks sound calls. `movement_evidence.py` indexes actors and movement. `aim_targets.py` reads opening target fields. `aim_history.py` compares allocation order, closes and checkpoint identities |
| What played or stopped? | `effect_sources.py` delimits windows. `continuous_effects.py` and `continuous_values.py` read component commands and their nested values, `location_effects.py` reads controller commands and `effect_updates.py` reads updates and replay records. `continuous_tracks.py` links plays and stops on one manager. `reload_evidence.py` checks reloads |
| Where did an effect come from? | `effect_stream.py` selects observations. `effect_snapshots.py` reads active items. `effect_timeline.py` compares initial state with subsequent commands. `effect_custody.py` follows carried items. `effect_projectiles.py` checks ownership across managers |
| Who could be linked at that tick? | `team_state.py` and `team_history.py` track roster, score, role and loadout writes. `controlled_pawns.py` checks possession. `effect_participants.py` retrieves participant evidence. `communication_calls.py` and `communication_links.py` compare voice requests, pulses and pings. Voice requests leave playback and audience unknown. An omitted halo action is distinct from an explicit action code of zero |
| Which other streams agree? | `charge_fields.py` and `effect_charge.py` compare Fissure release, equipment and charge evidence. `spike_calls.py` and `effect_records.py` compare timed bomb writes, calls and replay effects |

### Auditing unresolved calls

Both checks below print JSON counts and exit nonzero on failure. Use a
checkpoint export and generate the trace from **the same replay**. The
numeric IDs in a trace cannot establish source identity. Keep it private.

```bash
python tools/check_preserved_windows.py --export-dir match-export
cargo +1.86.0 run --release --locked -p vrfkit --example field_exports -- match.vrf > trace.tsv
python tools/check_rpc_frames.py --export-dir match-export --trace trace.tsv
```

`check_preserved_windows.py` accounts for whole unresolved ClassNetCache
payloads and post-RepLayout tails against the manifest in each stream.
`check_rpc_frames.py` compares recovered calls with the declaration
chronology, and exits 2 when the export holds no recovered call. Several
commands can fit the same envelope. The
[RPC audit](RECOVERED_RPCS.md) explains the additional evidence.
`state_rpc_signatures.py` limits empty calls to measured routes.
`state_rpc_evidence.py` checks surrounding actor and state observations.
`level_evidence.py`, `level_objects.py` and `level_panels.py` check static
actor identities, related commands and panel state.

### Downstream conversion tools

| Script | What it does |
|---|---|
| `to_valplay_bundle.py` | Parquet -> NDJSON bundle (events/movement/manifest), the format valplay's `compute_metrics.py` consumes. Checks packet order from the sort keys, then processes complete packets in windows. Shuffled inputs use one window so later rows can still join earlier groups. Keeps `raw_bits` for untyped rows and fields that need wire blobs even when typed, including `RoundInfos`, shot effect arrays and selected damage parameters. |
| `bundle_packets.py` | Groups fields and RPCs into complete packet windows and writes events in stable packet and time order. |
| `bundle_payloads.py` | Reconstructs property trees, array elements, combat report leaves and RPC calls for the adapter and comparators. |
| `bundle_shots.py` | Reads the shot effect arrays, resolves the weapon and fire mode, and checks geometry. |
| `equippable_table.py` | Weapon class path -> display name and category, maintained in the repository (`CompactPistol_C` stays "Compact Pistol", though the 13.06 game calls it "Bandit") |
| `arrow_json.py` | Internal JSON number formatting shared by the bundle and JSONL writers. Movement angle and velocity lookups require an exact match for every float32 bit pattern in the batch. Other values use bit-pattern dictionaries that distinguish signed zero. |
| `export_jsonl.py` | Streams a selected main/checkpoint Parquet table to atomic, schema-described JSONL: exact integers, raw bytes as hex, explicit nulls, projected columns, bounded row batches. See [JSONL](JSONL.md) |

#### What the bundle manifest carries

The bundle forwards the export's `quality` object and
`net_field_export_groups` list as JSON values. A missing or `null`
`net_field_export_groups` or unavailable quality becomes `null` in the
bundle; any other value of the key must be a list. A `ReplicatedMovement` string must decode to a JSON
object. Malformed declaration groups, invalid JSON, duplicate keys and
non-finite JSON numbers stop conversion before publication.
The `adapter` object records
`events_written`, `events_time_ms_regressions`, `field_rows_read`, movement,
NetGUID and Event row counts checked against the export, and every `losses`
counter including zeros. A change in `bundle_schema_version` makes valplay
rebuild the bundle. Valplay derives its own players from `BombPlayerState`
rows, keeping a set of character GUIDs, so the bundle omits `players`.

RPC rows group by packet, time, channel, actor, subobject, cache and
function handle. Within one group a repeated parameter name and checksum,
a repeated function marker, or a return to a parameter declared only at
handle zero starts a new call. Legacy exports without checksums use names
alone. The export has no call ordinal, so adjacent calls with disjoint
parameters and no known first parameter can still appear as one.

The adapter uses the packet and channel to group calls, then omits them
from `rpc_received`. Use the original CliReader export as the reference
for `compare_rpc_params.py`. Substituting the bundle can yield matching
parameter totals and a record mismatch because both coordinates are
required for the record check.

The `losses` counters distinguish several kinds of information loss.

- `rpc_param_collisions` counts overwritten keys within a call, including
  same-named parameters with different wire checksums. `empty_property_rows`
  and `empty_rpc_parameters` count named rows lacking both typed values and
  raw data. Function markers and expanded property containers are excluded.
  An unavailable requested blob has its own count.
- `untyped_shot_booleans` counts raw `bLocalEffect` and `bTransient` blobs
  passed through in the shot. A blob alone cannot establish a true flag.
- `effect_framing_deviations` counts affected shot arrays once per blob.
  It covers invalid counts, indices, terminators and payload widths, failed
  reads and residual bits. The adapter retains usable pairs. A fractional
  ammo or projectile count stops conversion before publication.
- `property_key_collisions` counts values overwritten by a same-named row
  of the same event, even when `handle` distinguishes them in the export
  (28,845 on the reference replay). `payload_shape_conflicts` was zero on that replay.
- `non_finite_movement_rows` counts rows containing `Infinity`, `-Infinity`
  or `NaN`. None occurred in the 1,018-export corpus.
- `non_finite_event_values` counts the same numbers in `events.ndjson`, one by
  one. They are written as they are, and a strict JSON parser rejects the line.
- A shot's effect value is `null` when its bits do not exactly fill their
  declared window, counted in `effect_half_read_pairs`. A tag sent twice keeps
  its last value (`effect_duplicate_tags`), and attack vectors numbered past 15
  are counted, not published (`shot_attack_vectors_unpublished`). These three
  counters were zero on five exports from 11.06 to china-13.11.
- `raw_blobs_unavailable` counts requested blobs that could not be built.
  A typed value can remain, or the field may be omitted. An undecoded
  `DamagedBone` is written as `null` and counted in `damaged_bone_undecoded`.
  Both counts and `non_finite_movement_rows` were zero on 11 exports from
  builds 11.06 through 13.06.
- Shot locations and rotations use typed geometry first. Untyped handle
  `248` requires exactly three 64-bit floats and `249` must consume its
  declared rotation bits exactly. Missing or unusable geometry falls back
  to zero and increments `fabricated_shot_locations` or
  `fabricated_shot_rotations`. An untyped blob stays in the RPC payload.

Field and actor clocks, channel indices, handles and GUIDs must be unsigned
32-bit integers, as must movement clocks and character GUIDs. The adapter
checks every ordering and data pass against the Parquet row count.
A boolean or floating-point count in the manifest cannot certify a table.
Empty field names count as unnamed. Array indices must be below 4,096.
Only synthetic array padding is removed, so an empty object in an exported
JSON value survives. Each NetGUID
registry row needs an unsigned 32-bit `net_guid`. Its `outer_net_guid`
and a field's `object_net_guid` may be null. For a repeated registry GUID,
the last row supplies both the path and the outer, including nulls. A raw
blob requires a bit count and binary data.
`events.parquet` contributes `server_timeline_event` rows with a string
group, unsigned 32-bit times and only the unsigned 32-bit words defined
for that group.
The adapter forwards `payload_*` only if the public tag and name match and
the finite timestamp is within 1.001 ms. It omits free-form metadata and
raw payloads. Events are stably sorted by `(packet_id, time_ms)`. Event
chunks use the greatest packet at or before their timestamp as an internal
sort key. The adapter counts time regressions and preserves the recorded
times. `crates/vrfkit/tests/adapter_contract.rs` and
`tools/tests/test_to_valplay_bundle.py` pin the shared constants, manifest
shape and ordering.

For the second command, set `VRFKIT_VALPLAY_DIR` to a separate valplay
checkout with its metrics dependencies installed.

```bash
python tools/to_valplay_bundle.py match-export -o match-bundle
python "$VRFKIT_VALPLAY_DIR/pipeline/metrics/compute_metrics.py" match-bundle -o metrics.json
```

Without `-o` the output is `out/valplay_bundle/<stem>-<12 hex digits>`.
The adapter sanitizes the stem and derives the suffix from replay metadata,
including the export path when replay identifiers are absent. Choose a new
or empty directory, or one containing exactly the three generated files
with matching converter, schema version and `adapter.source_key`. The adapter
stages the bundle before replacement and reports where to recover the prior
bundle if restoration fails. It compares the identity, size and modification
and change timestamps of all six source files before and after conversion.
A change cancels publication. Keep the source export stable throughout
conversion, since a metadata comparison cannot detect every concurrent write.

Historical medians over three reference runs were 0.84 s for
`vrfkit export`, 6.02 s for the bundle and 13.15 s for the external metrics
script. Compare revisions on the same machine and inputs before drawing
performance conclusions.

### Analysis helpers

Run the helpers from a source checkout. Each reads an export directory
and keeps unresolved evidence visible, including counters that are zero.

Choose a separate file for each analysis. The KillData tools refuse
12.10, 12.11 and 13.00. Check the [measured build list](KILL_OBSERVATIONS.md#measured-builds)
before running them. For map recovery, use a checkpoint export. The minimap
example also requires a local maps JSON file. The shared file writer refuses
`.vrf` and `.replay` names and checks existing destinations for a replay
header before publication. It must be able to read that header when
replacing a file. Keep the export's table names free even when a checkpoint
table is absent. Use UTF-8 without a byte order mark for `manifest.json`.

```bash
python tools/extract_match_observations.py --export match-export --out observations.json
python tools/extract_kill_observations.py --export match-export --out kill-observations.json
python tools/extract_kill_ledger.py --export match-export --out kill-ledger.json
python tools/extract_healing_observations.py --export match-export --out healing.json
python tools/extract_fastarray_observations.py --export-dir match-export --out-dir fastarray-output
python tools/extract_ground_volumes.py --export-dir match-export --out-dir ground-output
python tools/extract_section_observations.py --export match-export --out sections.json
python tools/section_timeline.py --export match-export --out section-timeline.json
python tools/extract_ability_lifecycle.py --export match-export --out ability-lifecycle.json
python tools/extract_rounds.py --export match-export --out rounds.parquet
python tools/extract_economy.py --export match-export --out economy.json
python tools/extract_ability_stats.py --export match-export --out ability_stats.json
python tools/extract_player_profiles.py --export match-export --out player_profiles.json
python tools/extract_unique_ids.py --export match-export --out unique_ids.json
python tools/extract_gunfight_state.py --export match-export --out gunfight_state.json
python tools/extract_spike_interactions.py --export match-export --out spike_interactions.json
python tools/extract_map_targeting.py --export match-export --out map_targeting.json --recover-unresolved
python tools/extract_input_events.py --export match-export --out input_events.json --include-events
python tools/extract_damage_events.py --export match-export --out damage_events.parquet
python tools/extract_active_effects.py --export match-export --out active_effects.parquet --tracks actor_tracks.parquet
python tools/extract_player_effects.py --export match-export --out player-effects.json
python tools/minimap.py --export match-export --maps maps.json
```

#### Derived Parquet tables

| Script | Output |
|---|---|
| `extract_rounds.py` | `rounds.parquet` has one row per observed start. Phase RPCs supply reset, start, buy end (`buy_end_ms` anchors `CastTime`), post-round and side switch. The extractor checks named RPCs where available and joins `roundStarted` to `RoundResults` by number. A surrender award can share the last start. Awards without starts add no rows. Filter `has_played_result` for confirmed results and inspect `result_index` and `score_award`. Bomb fields cover event times, location, planter, defuser, attempts, taps and half progress. A complete plant invocation can omit the site and default to A. Destination names are diagnostics. See [spike evidence](DATA.md#spike-attempts-and-round-outcomes). Ceremony and ultimate counts remain separate. |
| `extract_damage_events.py` | `damage_events.parquet` has one row per `MulticastNotifyDamage_{Point,Base}` invocation. It records time, victim actor, class and player subject when known, damager subject from `DamagerPlayerState`, weapon, origin/impact/direction/normal, dealt/taken/falloff, bone, regional damage, killed, wallbang, `kill_credit_player_state`, `damage_type` / `damage_type_name`, `is_zoomed` and `is_focus_mode`. The victim is the row's actor (`Character` can be zero on a utility kill). `weapon_source` identifies the route through `EquippableUsed`'s class, its optional NetGUID path or the ability object named by `DamageCauser`. The `NetTimestamp` and `RespawnNumber` sentinels and GUID 0 become null. A repeated parameter splits an invocation in the same bunch and increments a counter. A different clock or intervening field also ends the run. Invalid field clocks or identifiers, incompatible typed parameters, conflicting PlayerState subjects and malformed `characterDeath` keys cause exit 1 without publication. The same applies if player killing blows cannot be paired one to one with `characterDeath`. A `SpawnedCharacter` write proves a player body even without a roster subject. The reader counts non-body deaths and blows separately. The NetGUID table may be absent. If present, it must have valid, unique `net_guid` keys and text or null paths. |
| `extract_active_effects.py` | `active_effects.parquet`, one row per persistent ability instance (smoke/wall/molly/slow/trap/recon/orb) with class, spawn position, `actor_kind` (`projectile`/`game_object`/`zone`/`patch`/`pawn`/`other`) and open/close lifetime; `actor_net_guid` is `int64`. A `dormant` event does NOT end an instance (a settled smoke that stops replicating has not despawned); an instance that never closes stays open-ended and is counted, while a later wake and close keep its original open time. Packet order resolves boundaries in the same millisecond. A wake may change the channel. A close may omit its class. A conflicting class or channel, inconsistent packet order, invalid key or spawn position that cannot round-trip as three finite `float32` values stops publication. A wholly absent spawn stays null. Sonar bolts and pings have separate actor lifetimes. A trapwire's second endpoint is counted separately. Barbed-wire patches count as damage zones and net patches as slows. Unmapped game object, patch, projectile and zone classes are listed and counted even when the total is zero. The filter excludes weapons (`Gun_`) and Breach's through-wall flash. `--tracks <path>` also writes `actor_tracks.parquet`: one row per `ReplicatedMovement` update or `MulticastAddSmokeScreenPoint.Translation` wall point with its class and `source` (an untyped row, a partial component, a conflicting projection or an integer that loses precision in `float64` is kept with null coordinates and counted). The movement reader preserves signed zero |
| `extract_spike_carrier.py` | `spike_carrier.parquet`, one row per spike custody interval resolved to the manifest `subject`. Reads `BombEquippable_C.Owner` on the spike's own channel (so backpack carrying counts, not just in-hand) and follows proxy carriers (Gekko's Wingman) back through `Instigator`; any `SpawnedCharacter` pawn of a player counts, `carrier_identity_provenance` says which |
| `extract_round_rewards.py` | `round_rewards.parquet`, one row per `TrackedRewards` element life per player: reward name, grant strategy, source, instances and the nine `Rewards` windows read as little-endian int32 from the parent array window (index 1 is `credits`). The balance check prefers `Money` at the timestamp of `EndOfRoundBeforeRewardsMoney`, counting earlier writes separately. Every round end lands in one printed category, including overtime resets with a verified missing-player grant. An unexplained share over 1%, a conflicting balance projection or a duplicate, misplaced or contradictory reward or status child stops publication with exit 1 |

#### Observation reports and minimap checks

| Tool | What it produces |
|---|---|
| `aggregate_matches.py` | Aggregate verified role rates (`win`, `plant`, `post_plant`, `retake`, `half`) across multiple `--gameplay-json` or `--match-report` inputs into count-only `vrfkit.aggregate` or `vrfkit.compare` v1 JSON without modifying or exposing source paths. |
| `extract_ultimate_balance.py` | Use `--export-dir DIR --out-dir DIR [--with-checkpoints]` for point writes, balance steps, active spans, native uses and saved comparisons. The zero origin is conditional. |
| `extract_wall_paths.py` | Use `--export DIR --out FILE [--with-directions]` for accepted wall points, rejected observations and optional yaw comparisons. |
| `patch_onboard.py` | Compare two patch snapshots or exports across schema, handle, checksum and route guards and emit a disabled review scaffold (`vrfkit.patch_onboard` v1). |
| `patch_drift_matrix.py` | Run chronological cross-build and regional drift comparisons across historical patch transitions. |
| `client_ability_specs.py` | Static ability measurements, tuning, slot provenance and registration evidence lookup. |
| `reflection_arrays.py` | Sparse property or RPC arrays, edits, outcomes and slot modifiers across all measured builds. |
| `reflection_enums.py` | Versioned numeric enum codes, field spelling, width and padding checks. |
| `reflection_events.py` | Event chunks, round observations and checkpoint positions. |
| `reflection_ground.py` | Bounded ground fragment deltas and geometry. |
| `reflection_instances.py` | Ordered actor streams, instance calls, properties and retained windows. |
| `reflection_methods.py` | Whole declared RPC call envelopes and supplied argument handles. |
| `reflection_preserved.py` | Whole and trailing retained gameplay-effect windows. |
| `reflection_properties.py` | Scalar writes, static indices, scores, streaks and object references. |
| `reflection_schema.py` | Branch, stream, receiver, owner and declaration guards. |
| `reflection_values.py` | Exact primitive replication windows and bounded sparse update deltas. |
| `reflection_diagnostics.py` | Aggregate live role checks, Plummet Wires matches and per-axis nonfinite Patch Locations counts. |
| `reflection_labels.py` | Optional Top-15 numeric views with unsigned codes, sparse paths, bit ranges and evidence-based labels. |
| `ability_lineage.py` | Ability ownership, two-hop `Instigator` chains and split roles. |
| `combat_damage.py` | Ability-causer damage broadcasts separated from projectile cues. |
| `combat_evidence.py` | Opt-in combat claims, attribution, sparse reports and checked notifications. |
| `combat_falls.py` | Lethal fall attribution and same-life comparison evidence. |
| `combat_snapshots.py` | Independent checkpoint property and K/D/A comparisons. |
| `extract_effect_phases.py` | Receiver histories, commands and observed ability activation windows. |
| `extract_item_custody.py` | Physical weapon generations, transfers, storage, pulls and optional input joins. |
| `projectile_contacts.py` | Projectile bounces, predictions, sound and checked placement or damage witnesses. |
| `ultimate_evidence.py` | Measured ultimate point changes, conditional accounting, uses and reward evidence. |
| `ultimate_orbs.py` | Ultimate orb delivery pairs, hold outcomes and reciprocal orb receipts. |
| `ultimate_rewards.py` | Sparse `TrackedRewards` edits, pulses, independent loss streaks and refusals. |
| `ultimate_signals.py` | Low-level combat and objective action signal collectors. |
| `tactical_metrics.py` | Anonymous evidence-based tactical metrics (KAST, ADR, HS%, opening duels, clutches, multikills, economy tiers and site rates) from gameplay JSON or match reports. |
| `match_summary_card.py` | Bilingual (EN/KO) anonymous scoreboard cards, round strips, killfeeds and economy sparklines in Markdown, HTML, ANSI or JSON. |
| `export_formats.py` | Export anonymous normalized match tables (`matches`, `rounds`, `players`, `kills`, etc.) to CSV, NDJSON or SQLite with SQL views. |
| `replay_diff.py` | Anonymous structural regression comparator for `gameplay`, `vrfview` (plain/gzip) and `match-report` outputs. |
| `map_analytics.py` | 2D spatial heatmap grid binning, opening-duel hotspots, plant distributions and standalone colorblind-safe SVG renderer. |
| `session_analytics.py` | Stage one anonymous coaching pack (tactical metrics, EN/KO summary card, SQLite/CSV/NDJSON, per-map SVG heatmaps and session diff) atomically with stdlib only. |

The section observations, section timeline, healing, player effects and
`extract_input_events.py --include-events` commands stage large JSON arrays as
they go. Each array spills beyond 1 MiB to Python's temporary directory.
Allow room there for the encoded arrays as well as room beside the destination
for the complete new file. An extraction or write error leaves the old file in
place. Calls to the Python library functions still return lists in memory.

| Script | What it retains |
|---|---|
| `extract_economy.py` | `economy.json` combines `OwnerExclusivePlayerInfo.RoundInfos` snapshots with the purchase log from `PurchasedItemComponent`. If both children and the raw window are available, disagreement exits 1. Each update needs a unique `Owner` join at its time and packet. All updates to the same element must agree. Missing members stay null. `money_low` includes starting credit, carried money and in-round writes. See [credit resets and the two start fields](GAMEPLAY_API.md#reading-a-credit-snapshot) and [purchase attribution](GAMEPLAY_API.md#reading-a-purchase). |
| `extract_ability_stats.py` | `ability_stats.json` reconstructs `Comp_AbilityStatisticsReplicator_C.AbilityCastsThisRound` per component. It reports player, slot, round, cast time and location, effects, statistics, targets and effect locations. It checks typed `EffectLocations` children against the raw window, counts the empty-delta trailer and truncates nested arrays to their declared lengths. A malformed point clears changed positions in that update. An unreadable location array clears all previous positions for that cast. Invalid component changes and out-of-range child indices stop publication. A missing component yields no casts. |
| `extract_player_profiles.py` | `player_profiles.json` collects loadout asset IDs, tier, crosshair, ultimate points, ping, spectated players and callout regions. [Ultimate activations](DATA.md#ultimate-activity) include an initial true. An unreadable last write leaves the current value null. Force module applies and removals include module and source names from `net_guids`. The report counts members recovered from complete raw windows and unreadable members separately. `ServerFrameTimeMs` includes minimum, median, p99 and maximum. |
| `extract_unique_ids.py` | `unique_ids.json` groups `UniqueId` and `*SubjectUniqueId` evidence by prefix, type and ID. Each measured `FUniqueNetIdRepl` contains one prefix byte and two null-terminated FStrings (UTF-8 or UTF-16LE) consuming exactly 408 bits. Compares decoded values with typed `value_str` JSON and `manifest.players.subject`. Counts malformed windows by reason, malformed JSON, unmatched IDs and duplicate subjects or IDs. Tallies include field, group, prefix, type and stream, including zeros. Exit 0 means the export was readable. Unusable input exits 1. Keep this report private. |
| `extract_gunfight_state.py` | `gunfight_state.json` lists each weapon’s magazine and reserve ammo changes, zoom values and state-machine transitions, including `ClientResetStateMachine`. `net_guids` names the `AmmoComponent` resources. Zoom transition and cooldown codes stay numeric. The holder comes from `Owner` at or before the packet and the `SpawnedCharacter` join. Missing, zero or non-player owners stay null and are counted. Same-packet writes remain separate. Missing component keys or a scalar projection that contradicts the raw window stop publication. |
| `extract_spike_interactions.py` | `spike_interactions.json` traces plant and defuse attempts, outcomes, durations, rounds and subjects. It pairs plant RPCs by actor and component, retains unmatched calls and follows `BombDefuseState` per bomb lifetime. A missing enum can default to A only with intact, attributable evidence. A `BombDestination` name is diagnostic. A very short tap can count toward the round without identifying a detailed attempt. See [site ambiguity, restarts and checkpoint matching](DATA.md#spike-attempts-and-round-outcomes). |
| `extract_map_targeting.py` | `map_targeting.json`: `MapTargetingStateComponent.CursorWorldLocation` samples (builds that name no member read the bare group's 192-bit handle-2 row as three little-endian doubles and say so in `source`), `MulticastRespondToValidSingleMapClick.ClickedLocation` and `MulticastRespondToValidMapClick.WorldLocation` clicks with exact x/y/z, the caster from the latest actor-level `Owner` through that row, and per-player summaries. Single clicks name their source in `locations_source`. A multi-click keeps the child rows when they disagree with the raw array window. Both sides need finite, byte-identical coordinates to count as agreement. The default counts unresolved payloads. `--recover-unresolved` on a checkpoint export adds declaration-checked [map and teleport calls](RECOVERED_RPCS.md), their raw evidence and rejection counts in schema 2 |
| `extract_input_events.py` | The original framing and distribution report for `ClientReplayReceiveInputEventProcessingCapture`. `--include-events` includes raw slices per call. Its fifth bit and tag-0 `sequence` are mechanical slices. For the variant-specific readings and same-replay player associations use [the action reader](INPUT_EVENTS.md) |
| `extract_match_observations.py` | Evidence-labelled ammo changes, equip/reload intervals, round balances, team loadouts, defuse observations and economic state. All-zero `RoundInfos.StartOfRoundMoney` observations are withheld and counted in `suppressed_zero_round_starts` (12.04 through 13.11). A populated export retains explicit zeros. Unreadable scalar writes interrupt the history. A repeated equip write after an actor close and a repeated reload write at or after a round reset each begin a fresh interval. The JSON summary counts unreadable values by field and missing component GUIDs, including inventory and purchase components. It also records the input and source file hashes and checks inputs again before publication. Money decreases and transaction snapshots stay separate; temporal association is not a purchase ledger. A decrease between `switchTeams` and the next `roundStarted` (the team-switch credit reset) is published as `money_decreases_in_team_switch_window` and is never a snapshot's nearest decrease |
| `extract_kill_observations.py` | Main and checkpoint KillData updates with physical parent rows, checked raw windows and separate clocks. Requires a checkpoint export on one of [26 measured builds](KILL_OBSERVATIONS.md#measured-builds). |
| `extract_kill_ledger.py` | Matches native deaths to complete main updates by PlayerState, round and delay. Retains revisions, snapshots and unmatched observations. Same inputs plus `events.parquet`. See [the public example](KILL_OBSERVATIONS.md#public-example). |
| `extract_healing_observations.py` | Serialized heal amounts, section state, raw source rows and separate identity corroboration; sums do not establish effective HP restored or healing credit ([SECTION_OBSERVATIONS.md](SECTION_OBSERVATIONS.md#healing)) |
| `extract_section_observations.py` | Damage, healing, overheal-decay and reset section observations with raw parent/child checks; separates parentless records, known non-health sections and unresolved references ([SECTION_OBSERVATIONS.md](SECTION_OBSERVATIONS.md)) |
| `section_timeline.py` | The main-stream section timeline: each state's exact predecessor with explicit ordering/lifetime gaps, a strict (time-ordered) and a packet-ordered continuity decision, separate eligibility and arithmetic counters ([timeline](SECTION_OBSERVATIONS.md#timeline)) |
| `extract_fastarray_observations.py` | Numeric AbilitiesAndBuffs FastArray headers, deleted/changed item IDs and raw field offsets as NDJSON with each input window and physical row identity. Reads two routes, `_cnc_h1` under `AbilitiesAndBuffsComponent` and `__vrfkit_chained_cnc_h1__` under `/Script/ShooterGame.AresAbilitySystemComponent`, labelled with `route` and stream (`population`); accepts only what was measured (`_cnc_h1` main rows on 27 builds and chained rows in both streams on all 29). Unmeasured routes, unsupported builds and conflicting typed values keep their raw bits with a rejection reason and exit nonzero. Invalid field coordinates stop publication. For item values, additional routes and lifetimes see `extract_gameplay_effects.py` ([investigation](GAS_AND_PATCHVOLUME_INVESTIGATION.md)) |
| `extract_ground_volumes.py` | Cells of ground-area volumes (GroundVolumeComponent `FragmentInfo` items, including bare `PatchVolume` rows) with the names and checksums each replay declares: world-space polygon, floor, ceiling, grid cell, travel distances, status, owner class. Writes items, every source window with raw bits and status, and a receipt with zero-inclusive counts; exits nonzero on any rejected window. Measured builds only (through china-13.11). `Status` gets its enumerator name on 13.06 replays only ([GROUND_VOLUMES.md](GROUND_VOLUMES.md)) |
| `extract_ability_lifecycle.py` | Ability-path actor candidates with observed open/close/dormant events and explicit Owner/Instigator references. Player links are identity evidence, not proof of casts, and reach every `SpawnedCharacter` pawn of a player (`player_reference_provenance`). Writes must fall within both replay clocks while the actor holds the channel. A class conflict on wake preserves the references and suppresses the player link on both sides. Missing closes stay censored |
| `extract_player_effects.py` | `BlindManagerComponent.ActiveBlinds` updates and `EffectManagerComponent` continuous-effect start/stop observations (nearsight containers included), each with `target_identity` and its typed members. Only a `SpawnedCharacter` value admits `player_body` (any value of the manifest's `character_net_guids`; `identity_provenance` says which and `player_body_via_non_final_spawned_character` counts earlier pawns); a controlled camera, drone or targeting form does not become a player by possession, ownership or its own `PlayerState`. Non-player observations stay, preserving flash source evidence. Main stream only; totals count observations, not unique hits (array re-replication is retained, no cast attribution or start/stop join is inferred, and untyped members and ambiguous identities print even at zero). `totals.blind_coverage_counts` breaks down each parent: `verified` (matches its children), `empty_delta`, `unknown`, or `unsupported_build`. On 11.06 through 12.09 use `extract_blinds.py` to read raw parents. On supported builds re-export if `missing_or_partial` or `totals.blind_orphan_child_rows` is nonzero (an unverified zero does not show a player was never blinded) |
| `replay_timeline.py` | The merged timeline of [section 2](#incremental-folders-and-replay-timelines) |
| `minimap.py` | Minimap projection (`project`, crossed axes: u from `pos_y`, v from `pos_x`) and park-slot mask (`parked`, on both x and z), importable. As a command, `--export <dir> --maps <valorant-api /v1/maps JSON>` prints the share of live movement rows inside [0,1]^2 and the u/v range, exiting 1 for missing, conflicting or zeroed map constants, missing or nonfinite coordinates, no live row (the share prints as `?`), or a share below 99%. The constants file is the user's ([DATA.md](DATA.md#minimap-projection)) |

#### Shared Python modules

| Module | Role |
|---|---|
| `ability_checkpoints.py` | Compare saved casts with the preceding main update by index, identity and rank. |
| `ability_classes.py` | Exact ability class, agent, slot and actor-category catalog. |
| `gun_requests.py` | Compare ordered requests with purchase, ownership and money evidence. |
| `match_results.py` | Check result layouts, score awards, resends and optional saved comparisons. |
| `match_votes.py` | Compare surrender awards, draw thresholds and timed pauses to vote histories. |
| `mode_intake.py` | [Mode intake](MODE_INTAKE.md) checks Bomb and Swiftplay exports with `inspect` and compares discovery, holdout and control traces with `verify`. Candidate profiles stay disabled. |
| `review_v1_contract.py` | [Review v1](REVIEW_V1_CONTRACT.md) checks JSON or gzip, family links and coverage. Use `--check-exports` for independent producer controls or `--gameplay-text` for allowlisted labels only. |
| `player_info.py` | Join RoundInfos to preceding PlayerState.PlayerInfo writes. |
| `spike_clock.py` | Summarize bomb clocks and corroborate explicit terminal calls. |
| `ultimate_points.py` | Compare counter pairs under two origins and follow active-flag spans. |

`kill_state.py` validates complete KillData
bases and finisher revisions (the ledger's engine). `wire_bits.py` holds the
bit reader, replicated-array and FastArray-header parsers and the
Arrow-filtered Parquet row reader (row-group pruning, column projection,
`read_selected`, `read_net_guids`) shared by the section, healing, kill,
ground-volume and FastArray extractors; `validate_type_evidence.py` and
`bundle_shots.py` subclass its `Bits`. `player_identity.py` supplies
roster and pawn lookups to multiple extractors. It combines final manifest
pawns with nonzero typed `SpawnedCharacter` writes on Bomb or Swiftplay
PlayerStates in main
`fields.parquet`. This retains earlier pawns after a reconnect. Nested,
untyped and other-group writes are counted separately. Only pawns with
a known manifest subject and no competing PlayerState or subject are
assigned. A missing `players` list means an empty roster. Player GUIDs,
entries in `character_net_guids` and accepted write clocks must be unsigned
32-bit integers when present. A subject must be a string or null. Direct
PlayerState lookups through `manifest_subjects` skip missing, null and zero
actor GUIDs and reject conflicting subjects for the same nonzero GUID.
`extract_player_effects.py`, `extract_spike_carrier.py`,
`extract_ability_lifecycle.py`, `extract_healing_observations.py` and
`extract_damage_events.py` report identity counts including zeros.

**Reload observations** recognize `ReloadState` and `ReloadStateEmpty` with
packet endpoints, boundary labels and censor flags; `duration_ms` is null when
an entry or exit is uncertain, and `reload_magazine_increases` links positive
ammo transitions inside an observed interval through one weapon outer GUID.
They support, but are not, completed reloads, shots or a purchase ledger.

### Type and array evidence

`validate_type_evidence.py <export-or-parent> <specifications.json>` uses a
Python reader to test proposed types against raw payloads. Each specification
names an exact group and field. The decoder requires full payload consumption
and checks structure and observed ranges. Gameplay meaning needs separate
evidence. Use it before adding overlay types and with `--compare-typed` on
fresh exports. It reads byte-aligned primitives such as `UInt32` and `VectorDouble`
(three finite doubles in 192 bits). The independent LSB-first reader
handles `Bool`, `FString`, `ObjectNetGuid`, `EnumByte`, `EnumRemainingBits`,
`FName`, `FTextTree`, `RotationShort`, `VectorNetQuantize100`,
`RepMovementByte`, `RepMovementShort`, `RepMovementStationary` and
`UniqueNetIdRepl`.
It requires zero padding above `bit_count`. Its location check accepts
the scales allowed by the packed integers. The Rust test pins the
measured level per class.
Its recursive search skips an interrupted export's leftovers and refuses a table
without `manifest.json`. Unusable input produces one `error:` line and exit 2.
Write `--output` to a separate report path, keeping all table and manifest
names free, including missing checkpoint tables. A single field table
passed directly as input is protected even if it has a different extension.

The specifications in `tools/fixtures/type_evidence.json` cover additions
and checksum-scoped types by exported group. Most were checked on the
[original 1,018-replay audit](BUILD_VERIFICATION.md) and compared with typed
values on fresh exports of those 24 builds. The last seven specifications
cover plant and defuse parameters on `Comp_BombEvents` and orb pickups on
the Bomb and Swiftplay game states. Their sample covered 76 replays on
21 builds. Use `type_evidence_aliases.json` for Swiftplay aliases.
`type_evidence_rejected.json` is a negative control. Its proposed
`Byte` type cannot explain all of the observed `BombPlayerState_C.B` rows.

On a sample, `missing` lists absent entries. Any missing entry gives
exit 1 unless you pass `--allow-missing`. Even with that flag, observing
none gives exit 1. For `scoped_type_evidence.json`, an RPC parameter's
`Class:Function` group matches the exported `Class_ClassNetCache` group.
With `--output <report.json>`, the tool first publishes an `incomplete`
placeholder atomically so an interrupted run cannot leave an earlier pass.
It refuses other existing files. The report's `typed_mismatch_count` is
null unless `--compare-typed` ran. Provenance records both flags.

`validate_ability_array_evidence.py <export-directory> [...]` checks the
main `fields.parquet` parents for `ActiveBlinds` and
`MulticastSetPath.NetworkedProjectilePath`. It reads raw bits, requires
explicit terminators and exact consumption, and checks declarations.
It selects blind member handles by name and checksum in each manifest
because 11.06 orders them differently. Across the supplied exports,
finding neither route gives exit 2. With `--require-routes`, missing
either route gives exit 1.

Add `--compare-typed` to compare the emitted children's paths, context,
raw bits and values. Check the [route plan](LEGACY_BUILD_SUPPORT.md#measured-array-routes)
first. For example, through 12.09, the reader preserves blind parents
without emitting blind children. On the [51 public inputs](BUILD_VERIFICATION.md#public-recheck),
the raw check passed for 3,643 blind parents and 464 projectile paths.
The child check matched all 22,272 path children but failed on 1,846
nonempty blind updates in 44 exports. The other seven exports contained
neither route. Use the export and corpus checks for checkpoint tables.

`summarize_value_coverage.py <export-or-parent> [--jobs 4]` emits JSON on stdout
counting each row once if any typed column is non-null, zero, false and empty
strings included. Main and checkpoint denominators stay separate, missing
checkpoint tables are reported by export count, and malformed input gives
`complete: false` and a nonzero exit. It measures value presence, not semantics.

### Raw-property inventory

`analyze_raw_properties.py` streams a deterministic
size-stratified sample (up to six replays per selected build by default, or `--all`)
one temporary export at a time and inventories preserved unnamed/raw replicated
properties: build-level counts, bit widths and anonymous recurrence ranks, never
replay paths or names, group/actor/object/handle/checksum identifiers, hashes or
payloads. By default it selects the three newest builds found at the top
level. Use `--recursive` for subdirectories and repeat `--build` to select
particular builds. Even `--all` stays within the selected builds.
Every explicitly selected build needs a matching replay. The
inventory requires exact unsigned update coordinates and bit lengths.
It exits nonzero if an unnamed property row lacks exact-length `raw_bits`.
Zero and variation counts ignore unused padding bits in the last byte.
China builds count apart, as `china-13.11`. Select them with
`--build china-13.11`. JSON schema version 1 carries `scope`, per-build counts and bit-width histograms, recurrence totals and ranks
and the integrity verdict, with `identifier_redacted: true` and
`typing_inference_performed: false` explicit: it establishes preservation and
schema drift, not meaning.

```bash
python tools/analyze_raw_properties.py ./target/release/vrfkit "$VRFKIT_CORPUS_DIR" \
  --build 13.02 --build 13.04 --limit-per-build 8
python tools/analyze_raw_properties.py ./target/release/vrfkit "$VRFKIT_CORPUS_DIR" \
  --build 13.04 --all --format json > raw-property-inventory.json
```

### Timing

`bench_export.py` compares the median of five full exports by default
with `tools/baselines/bench.json`. The `--checkpoints` option selects
the separate `export_checkpoints` slot. A median more than 25% slower
or faster than the recorded time gives exit 1. Recheck on a quiet host
before attributing a difference to the parser.

`benchmark_resources.py` alternates complete baseline/candidate exports with
warmups, records wall/CPU time, peak RSS, throughput and output sizes, and
refuses a comparison unless Parquet bytes, normalized manifests and quality
counters match ([resource comparisons](RESOURCE_BENCHMARKS.md)).

---

## 6. Validation suite

See [CONTRIBUTING.md](../CONTRIBUTING.md#before-you-open-a-pr) for local
and CI checks. On 64-bit targets the default workspace suite includes
2314 Rust tests (Linux), 2295 Rust tests (Windows) or 2308 Rust tests (other Unix).
The tools suite has 6238 Python tests. Run the example tests separately with
`cargo +1.86.0 test -p vrfkit --examples --locked`.

Keep Rust source and comments ASCII for compatibility with Windows
console code pages. Use `python tools/check_ascii.py --check` to verify.

### Regression guards -- after non-trivial changes

Set `VRFKIT_CORPUS_DIR` to a local corpus. These Bash examples assume the
default Cargo output path. For a custom target directory or a Windows host,
adjust `exe` to the built executable. Run from the repository root.

```bash
cargo +1.86.0 build --release -p vrfkit --features export --locked
exe=./target/release/vrfkit
python tools/validate_corpus.py "$exe" "$VRFKIT_CORPUS_DIR" --redact-identifiers
python tools/check_decode_errors_corpus.py "$exe" "$VRFKIT_CORPUS_DIR" --redact-identifiers
python tools/check_decode_errors_corpus.py "$exe" "$VRFKIT_CORPUS_DIR" --redact-identifiers --checkpoints
```

The last command includes a separate checkpoint pass. Both tools scan the
top level unless given `--recursive`. `--redact-identifiers` replaces the
corpus root and replay basenames with run-local labels in diagnostics.
Keep raw exports and other tools' logs private.

**Pinned baselines.** These commands require the exact recorded inputs.
The per-build files cover the registered branches, including
`build_china_1311.json`. CI supplies only the public 12.10, 12.11 and 13.00
fixtures. Supply a local `--corpus` or `--replay` override when the stored
path differs. See [environment variables](../CONTRIBUTING.md#environment).

A [build audit](BUILD_VERIFICATION.md#public-recheck) checks validation,
checkpoint coverage and raw evidence. A baseline comparison also requires
the **recorded counters** for each file and the corpus. Historical baselines
can report `DRIFT` after a decoder starts recognizing additional RPCs.
Review the changed fields and parser revisions before updating any pin.

```bash
python tools/check_export_baseline.py --exe "$exe" --baseline tools/baselines/export_02d4d478.json --require-input
python tools/check_export_baseline.py --exe "$exe" --baseline tools/baselines/checkpoint_02d4d478.json --checkpoints --require-input
(
  for b in tools/baselines/build_*.json; do
    python tools/check_corpus_baseline.py --exe "$exe" --baseline "$b" --require-input || exit "$?"
  done
)
```

Omitting `--require-input` allows a missing corpus or replay to produce
`SKIP` and exit 0 unless `VRFKIT_REQUIRE_CORPUS` is nonempty. A link cycle,
access error or obsolete movement-counter baseline still fails. Checkpoint
baselines need `--checkpoints`. To check metrics, set `VRFKIT_VALPLAY_DIR`
to the external valplay checkout and run
`python tools/check_metrics_baseline.py --exe "$exe"` with the pinned inputs.

**Optional C# comparison.** Set `CSHARP_CLI` to the local CliReader executable,
`REFERENCE_REPLAY` to the same input for both readers and `REF` to a new
private directory for its export. Use the original NDJSON with its sibling
`manifest.json`. Neither comparator needs a filtered copy.

```bash
"$CSHARP_CLI" export "$REFERENCE_REPLAY" --output "$REF"
"$exe" export "$REFERENCE_REPLAY" --out out/nested
python tools/compare_combat_report.py --reference "$REF/events.ndjson" --ours out/nested/fields.parquet
python tools/compare_rpc_params.py --reference "$REF/events.ndjson" --ours out/nested/fields.parquet
```

Use a reference build that expands CombatReport `Rounds` and the RPCs
under comparison. An absent input gives exit 2. The RPC comparator also
needs the source SHA-256 from the C# manifest to check listed differences.
Missing provenance leaves the check incomplete. On the pinned 13.01
reference, all ten combat-report shapes matched. One
[damage record](FOLLOWUP.md#the-damage-record-only-vrfkit-emits)
occurred only in vrfkit. The RPC comparator accepts that exact listed
difference on that input. Other differences and stale exceptions exit 1.

Both comparators check the selected value columns and reject ambiguous
projections. Combat report array indices must be canonical decimal integers
below 4,096. RPC packet, actor and channel coordinates must be unsigned
32-bit integers in the Parquet export. A missing coordinate on the reference
side leaves an unmatched record. Conflicting spellings of the damage flag
in one reference payload are an input error.

### What each check covers

| Check | Evidence | Remaining limits |
|---|---|---|
| `validate_corpus.py` | ReplayData block framing | Checkpoints, types, gameplay meaning |
| `check_export_baseline.py` | Pinned counters and table rows, bytes and SHA-256 | Other inputs and unpinned counters |
| `check_decode_errors_corpus.py` | Network, overlay, struct, array, movement and RPC failures plus work and consistency checks | A route can disappear on one build while other builds still exercise the decoder |
| `check_decode_errors_corpus.py --checkpoints` | Adds checkpoint failures, lost RPC suffix bits and work counters | Some snapshots have no movement or applicable RPCs |
| `check_metrics_baseline.py` | Round, score and player metrics on 8 builds | Shared mistakes in the metrics pipeline |
| `compare_combat_report.py` | Value multisets for ten combat-report path shapes used as metrics inputs | Framing and per-record identity |

A clean framing verdict can coexist with missing scores. For example,
a moved `RoundResults` handle on 13.02 once stopped producing a score.
`check_metrics_baseline.py` runs the export, bundle and metrics pipeline.
It checks for positive objective round and player counts, agreement between
round and objective counts, a team score sum equal to the objective round
count, and positive damage whenever there are kills.

### Baseline updates

Explain every difference before passing `--update` to a baseline writer.
Check the counters and Parquet hashes from a fresh export of the original
input. The [native component migration](NATIVE_MOVEMENT_COMPONENTS.md#counter-and-source-api-migration)
replaced eight tail and trailer counters with nine structural counters.
There is no arithmetic conversion between them. Keep the original reports
as historical evidence until the new executable has been measured.

## 7. Supported builds

The per-build table is the README's
([Supported VALORANT builds](../README.md#supported-valorant-builds)), and every
row uses the [common audit](BUILD_VERIFICATION.md). The historical 1,018
replays through 13.06 were all strictly clean; in separate runs, 2 of 3 13.08,
5 of 5 13.09, 28 of 28 13.10, 4 of 4 13.11 and 5 of 5 china-13.11 replays are
clean. Every replay passes block validation and checkpoint export, all observed
evidence values match the independent Python decoder, and `Clean/checked` also
requires zero array and array-leaf errors; the report defines each denominator.
The [build checklist](../README.md#supported-builds-and-the-cost-of-a-new-build)
covers registration, layout selection and replay evidence.

### Checking a new build still matches every entry

A build that decodes cleanly can still have moved a class the overlay names, so
rows arrive untyped with every counter at zero (Cypher's tripwire did exactly
that between 13.00 and 13.01, `.../Ability_E/` -> `.../Ability_4/`; the tool
reports such a move `covered` once the new path is typed). After the new build
exports, compare its declarations with the builds before it:

Choose a fresh directory `NEW_EXPORTS` for the new sample. Set `NEW_REPLAYS`
to the input directory and `PRIOR_EXPORTS` to the root of the older exports.
Use the CLI built above. Keep the directories and reports private.

```bash
python tools/export_replays.py --exe "$exe" --corpus "$NEW_REPLAYS" --out "$NEW_EXPORTS" --checkpoints
python tools/check_entry_survival.py --root "$PRIOR_EXPORTS" --root "$NEW_EXPORTS"
python tools/check_entry_survival.py --root "$PRIOR_EXPORTS" --root "$NEW_EXPORTS" --show 'Gumshoe'
```

Include the previous build in the input roots. Each build is judged against
the preceding samples, gathered back to at least 30 replays. A structural finding is
a field its group stopped declaring; a move names the group that took over and
says, entry by entry, whether the successor's field still resolves to the same
type (`covered`) or not (`lost`); a vanished group had no successor and is only
reported. An absence fails only with evidence (at least 10 replays of the new
build declaring the group, 10 replays at all for a move, and a sampling
probability of 0.001 or less), so a build from a handful of replays reports
everything as weak, and a run with no larger build exits 2. Fix a `lost` entry by typing the successor
(`apply_type_corrections.py`, or the checksum or scoped tables), not by listing
it; list a finding in `tools/fixtures/entry_survival_expected.json` only when
the loss is correct, with reason and evidence (a listed item that stops matching
fails as `STALE` when its build could be judged).

Use stable copies for baselines. The game rotates its own replay directory.

## 8. Known limits

Build acceptance and preservation are separate from semantic completeness; the
[adoption limits](ADOPTION.md#support-and-preservation-limits) distinguish
historical corpus audits, current public checks, raw-window availability and
the gameplay layer's deliberately unresolved identities.

- **Untyped residual** -- the [`export`](#export) `Typed` is 85.3% on the reference export (denominator
  including RPC parameters). Check [raw storage](#fieldsparquet) and the
  [type evidence policy](../CONTRIBUTING.md#type-corrections-are-conservative)
  before interpreting a missing value.
- **`AbilitiesAndBuffsComponent`** has no native ClassNetCache declaration
  on the bare instance route. Use the [gameplay effects reader](GAS_AND_PATCHVOLUME_INVESTIGATION.md)
  on a checkpoint export. It checks the preserved parent and its body
  against the measured schema. Count the parent and child only once.
- **Scoreboard stats** -- release-13.02 replicates cumulative K/D/A through
  `BasicCombatStatsComponent` and combat score through `PlayerScoreComponent`,
  all typed `Int32`; valplay computes ACS as final Score over played rounds.
- **Team economy schemas** -- legacy `TeamEconomy` and newer `BaseTeamState`
  values need separate joins; availability in vrfkit does not establish that a
  downstream deployment consumes both.
- **Non-Bomb game modes** -- `GROUP_ALIASES` maps Swiftplay's
  GameState/PlayerState to the Bomb classes; valplay selects them with
  `is_game_state` / `is_player_state`.
- **Damage precision** -- vrfkit keeps the exact fractional wire damage; valplay
  additionally floors each final engagement segment, which reproduces Tracker ADR.

### Native transform evidence

`recover_native_binaries.py --binaries <archive-root> --output <recovered-root>`
recovers the seven protected 11.06--12.00 code images from SHA-256-pinned EXE
and `stub.dll` pairs (optional `pefile`, `unicorn`, `numpy`; analysis copies
only, input and output hashes checked; `--build 11.06` selects one).
`capture_native_transforms.py --binaries <archive-root> --recovered-binaries <recovered-root> --check`
verifies all 1,422 committed vectors (11.06--12.09, 13.08 and 13.09) against the
pinned native PE readers (optional `pefile`, `unicorn`; layout in
[LEGACY_BUILD_SUPPORT.md](LEGACY_BUILD_SUPPORT.md)); without `--check` it
regenerates `crates/vrf-transform/tests/data/native_vectors.rs`. Ordinary tests
read the vectors with no proprietary binary or emulator, and game binaries and
replay exports are never committed. The 13.10 boundary vectors also match all
eleven values upstream published as native captures from its arbitrary-length
reader: additional source evidence, not a capture vrfkit reran (the local
five-case integer-reader check and the upstream capture are distinguished in the
[reference comparison](REFERENCE_COMPARISON.md#upstream-revisions)).

### Windows release packaging

`package_release.py` creates and verifies the versioned Windows x64 ZIP used by
CI and tagged releases, rejecting invalid tags, wrong executable formats,
changed checksums, unexpected entries and mismatched provenance. Creation
checks the extracted version, help and dispatch for all six commands,
redacted failures and rejection of 1001 Hz. `verify --smoke` repeats these
checks on the native OS. `verify --replay` also runs redacted inspection,
viewer conversion at 0, 4, 12 and 1000 Hz, default-rate parity with 12 Hz,
movement samples and single-member gzip parity at 4 Hz. Use a checksum-verified public input with roster and movement.
Verification without either option is portable. The tag must name
the `[workspace.package] version` in `Cargo.toml` (after dropping the leading
`v` and any `+build` metadata; a prerelease suffix is part of the version, so
`v0.6.0-rc.1` needs workspace version `0.6.0-rc.1`), and both `create` and
`verify` refuse a mismatch. `package_release.py version` prints the workspace
version, and CI packages an untagged run as `v<version>+ci.<commit-sha>`.

Build the Windows target from a clean checkout. Use a new package directory.

```powershell
cargo +1.86.0 build --release --target x86_64-pc-windows-msvc -p vrfkit --locked
$version = python tools/package_release.py version
$commit = git rev-parse HEAD
$dist = "out/package-$commit"
python tools/package_release.py create --exe target/x86_64-pc-windows-msvc/release/vrfkit.exe --directory $dist --tag "v$version" --commit $commit
if ($LASTEXITCODE -ne 0) { throw "Package creation failed" }
$digest = (Get-FileHash "$dist/vrfkit-v$version-windows-x64.zip" -Algorithm SHA256).Hash.ToLowerInvariant()
python tools/package_release.py verify --directory $dist --tag "v$version" --commit $commit --expected-sha256 $digest --smoke
```

The ZIP holds the executable, license, third-party notice and `build-info.json`,
beside a `.zip.sha256`. Only tag pushes publish a GitHub Release, after the
complete CI run and a packaged-binary replay audit ([release
maintenance](../CONTRIBUTING.md#tagged-windows-releases)).

The sidecar is the lowercase SHA-256, two spaces, archive basename and LF.
Obtain the expected digest independently on the consumer runner. Verification
compares `LICENSE` and `NOTICE.md` with LF-normalized source texts and
checks tag, commit, target and executable hash in `build-info.json`.

### Optional Linux packaging

On x86-64 GNU/Linux the helper defaults to a reproducible `.tar.gz` when
the Linux target is explicit. Use `--format zip` on both commands for ZIP.
This is a local packaging path. GitHub Releases publish Windows x64 only.
The ELF check requires the x86-64 GNU interpreter and the archive preserves
mode 0755. Check libc compatibility on each intended deployment host.

```bash
set -eu
target=x86_64-unknown-linux-gnu
commit=$(git rev-parse HEAD)
tag=v$(python tools/package_release.py version)
dist=$(mktemp -d)/package
cargo +1.86.0 build -p vrfkit --release --locked --target "$target"
python tools/package_release.py create --target "$target" --directory "$dist" \
  --tag "$tag" --commit "$commit" --exe "${CARGO_TARGET_DIR:-target}/$target/release/vrfkit"
archive="$dist/vrfkit-$tag-linux-x64.tar.gz"
digest=$(sha256sum "$archive" | cut -d ' ' -f 1)
python tools/package_release.py verify --target "$target" --directory "$dist" \
  --tag "$tag" --commit "$commit" --expected-sha256 "$digest" --smoke
```

### Uniform build verification

`verify_build_corpus.py` deduplicates replays across recursive corpus
roots by SHA-256. Each input needs successful `validate` and
`export --checkpoints` runs, required summary counters, consistent
row counts and at least one independent raw/typed comparison. Each
replay needs main movement work and each build needs checkpoint blocks
and decoded overlay values. Preserved unknown RPCs and unobserved
evidence fields are reported separately.

The [GUID cross-check](CHECKPOINT_PATH_RESOLUTION.md#cross-check-against-the-main-stream)
rebuilds paths from checkpoint declarations. It counts unjoined GUIDs and
requires at least one indexed join. Uncorroborated path differences and
outer mismatches fail the replay. Add `--strict-guid-case` to fail even
corroborated indexed case aliases.

```powershell
python tools/verify_build_corpus.py --exe target/release/vrfkit.exe --corpus $env:VRFKIT_CORPUS_DIR --work-dir out/private-audit --output out/private-report.json --jobs 4
```

Choose new work and report paths. Keep the work directory private.
The report contains hashes and counts. The [method and results](BUILD_VERIFICATION.md#method)
cover the checks, failure handling and historical inputs. `check_docs.py`
compares README's build labels and counts with the committed report and
Rust registry. It also checks the transform count here and the separate
[arithmetic evidence](BUILD_VERIFICATION.md#arithmetic-evidence) against
the registry and vector fixtures.
