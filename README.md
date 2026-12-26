# vrfkit

![CI](https://github.com/yakisoba0728/vrfkit/actions/workflows/ci.yml/badge.svg)
![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)
![rust](https://img.shields.io/badge/rust-1.86%2B-orange.svg)
![edition](https://img.shields.io/badge/edition-2024-orange.svg)
![builds](https://img.shields.io/badge/builds-11.06--13.11-yellow.svg)
![workspace unsafe policy](https://img.shields.io/badge/workspace%20unsafe-forbidden-success.svg)

A Rust toolkit that parses VALORANT replay files (`.vrf`, Unreal Engine network
replay format), streams records through a Rust API and exports them to Parquet.
It reads 29 registered game builds, 11.06 through 13.11 (including
china-13.11), and ships a Python `tools/` suite that validates the output and
derives analytical views.

- **Workspace:** 10 crates (plus a test-only `dev/vrf-testkit` and the
  `extract-component-classes` tool). Edition 2024, MSRV 1.86, Apache-2.0.
- **Safety:** every workspace crate forbids unsafe Rust; that policy does not
  extend to third-party dependencies. Oodle-format decompression uses the Rust
  `oozextract` implementation, and default Parquet output uses native Zstd
  through `zstd-sys`.

> Derived from [ValorantReplayParser](https://github.com/michel-giehl/ValorantReplayParser)
> (MIT); see [`NOTICE.md`](NOTICE.md) for attribution and [Provenance](#provenance)
> for the audited upstream revisions.
> Not affiliated with, endorsed by, or approved by Riot Games.

## Where to read next

| I want to... | Read |
|---|---|
| Browse every document (active and archived) | [`docs/README.md`](docs/README.md) |
| Build from source, pin a revision, run a first Rust or Python recipe | [`docs/ADOPTION.md`](docs/ADOPTION.md) |
| Run the CLI and read every tool and output column | [`docs/USAGE.md`](docs/USAGE.md) |
| See what is extractable and whether it is typed | [`docs/DATA.md`](docs/DATA.md) |
| Check a shot, ability, life or effect against other replay streams | [`docs/REPLAY_EVIDENCE.md`](docs/REPLAY_EVIDENCE.md) |
| Use the Rust reader: callbacks, ownership, errors | [`docs/RUST_API.md`](docs/RUST_API.md) |
| Use the optional gameplay observations | [`docs/GAMEPLAY_API.md`](docs/GAMEPLAY_API.md) |
| See which optimizations were kept and rejected | [`docs/PERFORMANCE_NOTES.md`](docs/PERFORMANCE_NOTES.md) |
| Build, test and open a PR | [`CONTRIBUTING.md`](CONTRIBUTING.md) (agents: [`CLAUDE.md`](CLAUDE.md)) |

**Upgrading:** release notes are in [`CHANGELOG.md`](CHANGELOG.md). From 0.8.2,
read the [0.9.0 Rust API migration](docs/RUST_API.md#migrating-from-082-to-090)
(`FieldRecord.value` is now a `FieldValue`, several wire types changed). From
0.5.x or earlier (0.6.0 changed manifest counters, summary lines and the Rust
API) also read the [output counter and Reader API migration](docs/archive/PHASE_C_MIGRATION.md)
and the [error, network and publication changes](docs/archive/FINAL_CONSOLIDATION_MIGRATION.md).

## Quick start

These examples target [**0.9.0**](https://github.com/yakisoba0728/vrfkit/releases/tag/v0.9.0).
Build from the tag below for global and China 13.11 support. Record the full source revision
when reproducing a result or embedding the library. Tools listed under
[Unreleased](CHANGELOG.md#unreleased) need a `main` checkout.

### Download

Tagged releases attach a Windows x64 CLI: `vrfkit-<tag>-windows-x64.zip` and its
`.zip.sha256` checksum. The ZIP holds `vrfkit.exe`, `LICENSE`, `NOTICE.md` and
`build-info.json` (tag, source commit, target and binary hash). Verify the
checksum before running anything from the archive:

```powershell
(Get-FileHash .\vrfkit-<tag>-windows-x64.zip -Algorithm SHA256).Hash.ToLower()
Get-Content .\vrfkit-<tag>-windows-x64.zip.sha256   # the two hashes must match
Expand-Archive .\vrfkit-<tag>-windows-x64.zip -DestinationPath .\vrfkit
.\vrfkit\vrfkit.exe --version
```

The ZIP is the CLI only. The Rust API and the Python tooling come from a
source checkout, and a packaged version carries the features of its own tag;
see [release maintenance](CONTRIBUTING.md#tagged-windows-releases).

### Build from source

```bash
git clone --branch v0.9.0 --single-branch https://github.com/yakisoba0728/vrfkit.git
cd vrfkit
git rev-parse HEAD

# Install the pinned toolchain once if needed.
rustup toolchain install 1.86.0 --profile minimal
cargo +1.86.0 build --release -p vrfkit --locked

./target/release/vrfkit inspect match.vrf          # add --json for machine-readable output
./target/release/vrfkit validate match.vrf --diagnostics
./target/release/vrfkit gameplay match.vrf --json  # source-branch match summary without export
./target/release/vrfkit export match.vrf --out match-export --checkpoints
```

On Windows PowerShell, use `.\target\release\vrfkit.exe`. A source build does
not add the binary to `PATH`. The workspace crates are not published to
crates.io: the [adoption guide](docs/ADOPTION.md) is the canonical place for an
exact source pin, dependency flags and a first projected Python read.

`inspect` parses container metadata and lists chunks without decoding packets;
`inspect --json` prints the same facts as one JSON document (`--redact-identifiers`
hides the friendly name, session GUID and timestamp). `validate` walks
ReplayData content blocks and reports
a structural verdict; it writes no files and does not establish checkpoint or
semantic correctness. `export` writes the Parquet tables and manifest described
under [Output](#output) into `--out`, which must be new, empty or a previous
export: anything else in it is refused, never deleted. Options and the replay
path may come in any order. Column schemas, the `tools/` scripts, the full
validation suite and per-crate usage are in [`docs/USAGE.md`](docs/USAGE.md).

### Rust applications

Use `ReplayReader` for main-stream records and native Event payloads without
writing Parquet. It borrows callback batches, preserves available raw windows
and returns quality counters. `read_path` reads container chunks from a
read-only, seekable file; it does not retain the complete replay. Checkpoint
snapshots are skipped by default; `ReadOptions` can opt into separate
checkpoint callbacks. `read_bounded` accepts finite nonseekable input with an
explicit encoded-byte cap. The [Rust API guide](docs/RUST_API.md) covers
ownership, errors, buffering and quality checks. Aggregate-only examples:

```bash
cargo +1.86.0 run --release -p vrfkit --no-default-features --locked --example stream_replay -- match.vrf
cargo +1.86.0 run --release -p vrfkit --no-default-features --locked --example gameplay_events -- match.vrf
cargo +1.86.0 run --release -p vrfkit --no-default-features --locked --example stream_checkpoints -- match.vrf
cargo +1.86.0 run --release -p vrfkit --no-default-features --locked --example gameplay_identity -- match.vrf
cargo +1.86.0 run --release -p vrfkit --no-default-features --locked --example gameplay_inputs -- match.vrf
```

The optional [gameplay helpers](docs/GAMEPLAY_API.md) project validated native
round starts, deaths and spike events, plus observed round-phase fields, and run
only when called. A separate `MainIdentityTimeline` resolves proven body
relationships while retaining missing and ambiguous evidence. Native Event actor
GUIDs are not automatically joined to accounts or kill credit. Lifecycle rules
and the explicit-cap stdin example are in the
[migration guide](docs/archive/PHASE_C_MIGRATION.md).

## Why this exists

vrfkit preserves raw replicated-property windows alongside decoded values. In
framed RepLayout streams a field carries a handle and bit length before its
value, so a known field boundary can be preserved without knowing its type; the
replay's `NetFieldExportGroup` declarations resolve handles to names where that
schema is available. Unknown properties and unresolved RPCs keep their raw
payloads, and typed values are an additive overlay.

This is a preservation strategy with explicit accounting, not a lossless replay
archive: framing failures, missing schema attribution and semantic coverage are
separate measurements, successful movement decodes can be represented by their
rows instead of a duplicate raw RPC, and synthesized child rows may have no
independent raw window. See the
[adoption limits](docs/ADOPTION.md#support-and-preservation-limits).

## Supported VALORANT builds

The table retains the historical, revision-specific audits linked in
[build verification](docs/BUILD_VERIFICATION.md). The 0.6.0 source was run on
1,011 archived private replays of 24 builds, all strictly clean
([0.6.0 revalidation](docs/BUILD_VERIFICATION.md#060-revalidation)); public-replay
runs at their recorded revisions are listed in the same document.

| 🎮 Build | 🌿 Branch | ✅ Clean/checked | 🔎 Verified by |
|---|---|---:|---|
| **13.11** | `release-13.11` | 4/4 | Validation + checkpoints + typed/raw |
| **china-13.11** | `release-china-13.11` | 5/5 | Validation + checkpoints + typed/raw |
| **13.10** | `release-13.10` | 28/28 | Validation + checkpoints + typed/raw |
| **13.09** | `release-13.09` | 5/5 | Validation + checkpoints + typed/raw |
| **13.08** | `release-13.08` | 2/3 | Validation + checkpoints + typed/raw |
| **13.06** | `release-13.06` | 38/38 | Validation + checkpoints + typed/raw |
| **13.05** | `release-13.05` | 401/401 | Validation + checkpoints + typed/raw |
| **13.04** | `release-13.04` | 108/108 | Validation + checkpoints + typed/raw |
| **13.02** | `release-13.02` | 205/205 | Validation + checkpoints + typed/raw |
| **13.01** | `release-13.01` | 215/215 | Validation + checkpoints + typed/raw |
| **13.00** | `release-13.00` | 1/1 | Validation + checkpoints + typed/raw |
| **12.11** | `release-12.11` | 1/1 | Validation + checkpoints + typed/raw |
| **12.10** | `release-12.10` | 1/1 | Validation + checkpoints + typed/raw |
| **12.09** | `release-12.09` | 3/3 | Validation + checkpoints + typed/raw |
| **12.08** | `release-12.08` | 3/3 | Validation + checkpoints + typed/raw |
| **12.07** | `release-12.07` | 3/3 | Validation + checkpoints + typed/raw |
| **12.06** | `release-12.06` | 3/3 | Validation + checkpoints + typed/raw |
| **12.05** | `release-12.05` | 3/3 | Validation + checkpoints + typed/raw |
| **12.04** | `release-12.04` | 3/3 | Validation + checkpoints + typed/raw |
| **12.03** | `release-12.03` | 3/3 | Validation + checkpoints + typed/raw |
| **12.02** | `release-12.02` | 3/3 | Validation + checkpoints + typed/raw |
| **12.01** | `release-12.01` | 3/3 | Validation + checkpoints + typed/raw |
| **12.00** | `release-12.00` | 3/3 | Validation + checkpoints + typed/raw |
| **11.11** | `release-11.11` | 3/3 | Validation + checkpoints + typed/raw |
| **11.10** | `release-11.10` | 3/3 | Validation + checkpoints + typed/raw |
| **11.09** | `release-11.09` | 3/3 | Validation + checkpoints + typed/raw |
| **11.08** | `release-11.08` | 3/3 | Validation + checkpoints + typed/raw |
| **11.07** | `release-11.07` | 3/3 | Validation + checkpoints + typed/raw |
| **11.06** | `release-11.06` | 3/3 | Validation + checkpoints + typed/raw |

Measured on all **1,018 unique available replays** across the 24
branches through 13.06, plus 3 13.08, 5 13.09, 28 13.10, 4 13.11 and 5 china-13.11 replays in separate runs, every row by the
[same acceptance rule](docs/BUILD_VERIFICATION.md):
ReplayData validation, checkpoint-enabled export, the independent comparisons on
observed evidence fields, and the strict array and array-leaf error counters.
✅ **1,018/1,018** through 13.06 are clean -- not a claim that every field is
understood. The 13.08 replay that is not clean fails the checkpoint GUID
cross-check on a name that differs only in case, and the audit stops there for
it ([details](docs/BUILD_VERIFICATION.md#1308)). The 13.10 transform passes the
block oracle, and the CombatReport and damage RPC array layouts decode with zero
main and checkpoint array leaf errors ([details](docs/BUILD_VERIFICATION.md#1310)).
A [separate 13.11 integration run](docs/BUILD_VERIFICATION.md#1311-integration-run)
exported 49 more replays; two failed the strict checkpoint GUID comparison.

Structured-array child rows are admitted per build and per route, only where a
replay verified them. There are 18 measured routes: all 18 run on 13.01--13.06,
13.09--13.11 and china-13.11, 17 on 13.08 (no projectile path) and a subset on
11.06--13.00 ([routes](docs/DATA.md#structured-array-children),
[per build](docs/LEGACY_BUILD_SUPPORT.md#measured-array-routes)). Check
`totals.blind_coverage_counts` in the player effects output for verified,
empty, incomplete and unknown deltas; re-export if `missing_or_partial` or
`blind_orphan_child_rows` is nonzero.

All branches are `++Ares-Core+release-<build>`. Adding a build is one
`transforms!` line; see [Adding a new build](#supported-builds-and-the-cost-of-a-new-build).

## Highlights

- **Preservation with explicit accounting** -- unknown property payloads and
  unresolved whole RPCs remain raw; stream failures remain visible. Typed
  values are an *additive* overlay, and the nullable `compatible_checksum`
  column separates untyped fields from fields lacking a descriptor.
- **Self-describing stream** -- field names come from the replay's
  `NetFieldExportGroup`; no hardcoded agent or map names in the parser.
- **Main and checkpoint Parquet output** -- six main tables, plus seven
  checkpoint tables with `--checkpoints`, ready for polars, pandas or DuckDB.
  Output is byte-for-byte identical run to run.
- **Machine-readable inspection** -- `vrfkit inspect --json` (optionally
  `--redact-identifiers`) reports the header, custom versions and chunk list;
  the manifest also records the network versions and the VALORANT header
  extension.
- **Gameplay views** -- spike plant/defuse/custody, per-player economy, ammo and
  equipped weapon, absolute health from the damage log, status effects,
  persistent ability effects and ability statistics, each with explicit gaps
  rather than invented durations ([analysis helpers](docs/USAGE.md#analysis-helpers)).
  0.9.0 adds streaming `extract_economy.py`, `extract_ability_stats.py` and
  `extract_player_profiles.py`, and upgrades `extract_rounds.py` (plant site and
  position, planter, defuser) and `extract_damage_events.py` (weapon source,
  damage type, kill credit).
- **Tactical analysis on main**. [Run `match_report.py`](docs/USAGE.md#tactical-engagements-and-match-reports)
  for played rounds, player and team totals, opening kills, trades, assists,
  retakes and [ultimate activity](docs/DATA.md#ultimate-activity).
  It includes the `extract_engagements.py` evidence files.
  `extract_round_participants.py` checks penalty lists and
  [`extract_respawn_counts.py`](docs/LIVES.md#compare-the-character-counter-at-a-checkpoint)
  compares character and inventory counters against reset calls.
- **Typed identities and events** -- `manifest.players` (account UUID -> actor
  -> character) and event `word0`/`word1` (killer/killed NetGUID, round index);
  the server-written Event chunk independently confirms the kill log (132/132
  in order on one 13.01 replay, 9,677/9,677 over 71 replays on 13.02).
- **Rust reader API** -- synchronous borrowed record batches, native Event
  payloads, opt-in isolated checkpoint snapshots, indexed `CheckpointReader`,
  opt-in `ReadOptions::with_wire_values(true)` wire observations, and explicit
  quality counters ([library guide](docs/RUST_API.md)); encoded chunk sizes,
  schema declarations and bunch headers are capped before allocation
  ([schema limits](docs/SCHEMA_LIMITS.md)). Source-branch
  [gameplay helpers](docs/GAMEPLAY_API.md) add `vrfkit::gameplay::read_path`,
  `MatchBuilder`, `InputTimeline`, `economy`, `connections`, `targets`,
  `abilities`, `effects` and `health` directly on the main stream without an
  export directory.
- **Workspace unsafe-code policy** -- `#![forbid(unsafe_code)]` in every crate;
  the core-only Reader excludes Arrow, Parquet and Zstd.
- **1677 Rust tests (Linux)**, **1658 Rust tests (Windows)** and
  **1671 Rust tests (other Unix)** plus validation of framing, byte counts,
  decode errors and semantics.

## Output

The main export writes six Parquet tables plus `manifest.json`; `--checkpoints`
adds seven checkpoint tables. The tables, their columns, the join rules and
the traps (a per-round tick, `open` / `close` / `dormant`, an `FDateTime`
timestamp) are in [`docs/USAGE.md` section 3](docs/USAGE.md#3-output); the
catalogue of what is extractable and typed is [`docs/DATA.md`](docs/DATA.md).

### JSONL for Python and other consumers

```bash
python -m pip install -r requirements.txt
python tools/export_jsonl.py --export match-export --table fields \
  --columns bit_count raw_bits value_i64 value_f64 value_bool value_str --out fields.jsonl
```

For a direct Python read, the [batch recipe](docs/ADOPTION.md#python-parquet-and-jsonl)
projects the same columns one batch at a time. The [JSONL format](docs/JSONL.md)
has a schema header, exact integer tokens, hexadecimal binary values and
explicit nulls; conversion uses bounded row batches, publishes atomically and
preserves selected values and row order. It does not infer gameplay events.

## Status

The current release is **0.9.0**: see its [changelog](CHANGELOG.md#090---2026-12-18),
[measurements](docs/PERFORMANCE_NOTES.md#090-performance-and-peak-rss-pass) and
[Rust API migration](docs/RUST_API.md#migrating-from-082-to-090). Work merged since
then is under [Unreleased](CHANGELOG.md#unreleased).

**Test suites.** A local `cargo +1.86.0 test --workspace --locked` run passed
**1677 Rust tests (Linux)** with zero failures or ignored tests. Platform gates
select **1658 Rust tests (Windows)** and **1671 Rust tests (other Unix)**.
The full Python suite has **5168 Python tests**. The documentation guard
measures the executing platform's suites. The [common build audit](docs/BUILD_VERIFICATION.md) records replay
validation, checkpoint export and independent value checks for each supported
build. The [native movement component correction](docs/NATIVE_MOVEMENT_COMPONENTS.md)
has its own validation; its [private-corpus revalidation](docs/BUILD_VERIFICATION.md#060-revalidation)
found 0 component errors in 1,011 replays.

Tagged Windows releases provide a ZIP and SHA-256 checksum (see
[Download](#download)); the release workflow runs the complete CI on the tagged
commit, checks the packaged binary against a public replay, and publishes the
verified ZIP without rebuilding it ([release maintenance](CONTRIBUTING.md#tagged-windows-releases)).
What CI runs is in [CONTRIBUTING.md](CONTRIBUTING.md#what-ci-runs); the
private-corpus checks stay local.

The crates, their layers and feature flags are in
[`docs/USAGE.md` section 4](docs/USAGE.md#4-using-it-as-a-library), and the
layered validation suite and what each layer misses in
[section 6](docs/USAGE.md#6-validation-suite). Timing is `tools/bench_export.py`;
paired CPU, memory and exact-output comparisons are in
[resource benchmarks](docs/RESOURCE_BENCHMARKS.md), and the optimizations kept
and rejected in [`docs/PERFORMANCE_NOTES.md`](docs/PERFORMANCE_NOTES.md).
Same-input comparisons with the pinned C# reference
([scope](docs/REFERENCE_COMPARISON.md)) treat neither parser as ground truth and
claim no equal-work speed ratio.

## The Event chunk -- the server's own timeline

The `.vrf` Event chunk is the event list the server labeled and wrote itself,
stored elsewhere in the file under a different encoding. vrfkit reads it.

```
characterDeath 132 | characterUltimateUsed 34 | roundStarted 18
spikePlanted 9 | spikeDefused 1 | switchTeams 1          (02d4d478, 195 events)
```

The 132 `characterDeath` events exactly match the 132 `MulticastNotifyKilledEnemy`
events we extracted from RPCs. The two payload words are the killer/killed
NetGUIDs, and **132/132 match in order** (0/132 matched reversed).

Scope, to be precise: the killer/killed pair diff is for **one replay**. A
separate Event-only sweep covered **527 files and 109,126 chunks** across
releases 13.01, 13.02 and 13.04. Every outer chunk and known inner payload was
consumed exactly, with zero unknown groups and zero residual bytes.

The payload layout is `[u32 group tag][N x u32 words][FString
"EReplayEventGroup::<Name>"][f32 seconds]`, and `N` is the residual-zero count
per group (CharacterDeath = 2, CharacterUltimateUsed / RoundStart / SwitchTeams
= 1, SpikePlanted / Defused / Exploded = 0), with one stable tag per group
(8, 11, 2, 3, 4, 5 and 6). vrfkit exports `word0`/`word1`, `payload_tag`,
`payload_name` and `payload_seconds` only when the arity, tag, name string
(at most 40 bytes) and `payload_seconds * 1000 - time1` (measured maximum
0.999878 ms, tolerance 1.001 ms) all agree; on any mismatch those nullable
columns stay empty and `raw_payload` keeps the original.

## Whole-corpus robustness

The [common audit](docs/BUILD_VERIFICATION.md) checks 1,018 unique replays
across 24 builds: every ReplayData validation and checkpoint export succeeds,
independent typed/raw comparisons match 13,387,751 observed values, and all
1,018 pass the strict quality gate.

A 100% block pass rate means every measured block reached an ordinary
field/RPC row or an explicit preservation row; partial reassembly rejections
are outside that score, and `malformed framing 0` does not prove that earlier
transport stages kept every payload. It is **not** a typing claim either: a
block that cannot be assigned a `_ClassNetCache` group has inner handles
nothing can name, so it becomes one reserved row (`handle = u32::MAX`, the
complete decoded payload in `raw_bits`) counted under `RPC unresolved/raw` --
uninterpreted, not lost.

## Type overlay

For any field whose inner stream can be walked, the raw bits are always
exported; when the type is known, the `value_*` columns are filled **as an
overlay.** If the type is unknown, or decoding fails, the row's `raw_bits`
remains. The only exception is a ClassNetCache block whose group cannot be
identified: it emits one preservation row (`handle` = `u32::MAX`, full payload
in `raw_bits`) and an explicit unresolved/raw diagnostic rather than pretending
the properties were decoded.

The overlay table (`crates/vrf-decode/src/table.rs`) -- 284 groups, 1,219
entries, 96 handles -- is maintained in the repository, and
`tools/apply_type_corrections.py --check` keeps every measured type in it.
Four names resolve without a table entry: `Owner`, `Instigator`,
`AttachParent` and `Controller` are object references the engine replicates
on every actor, always as a NetGUID, so they resolve by name after the table
and the scoped types miss -- a claim about Unreal, not about one Blueprint.

`02d4d478` (`02d4d478-1dfb-4412-9a77-29ca29105a9d.vrf`), as recorded by the
committed export baseline `tools/baselines/export_02d4d478.json`:

```
Decoded OK:   843,283      Decode errors:      0
Raw/Skip:      22,409      Not in table: 122,054
No field name:  1,249      Typed:          85.3%
Effect blobs:  61,617
```

The five buckets (with `Decode errors: 0`) partition `Rows offered` exactly
(843,283 + 0 + 22,409 + 122,054 + 1,249 = 988,995), and `Typed` is
`Decoded OK / Rows offered`. `check_docs.py`
compares these counters and USAGE's Parquet row/byte table with that baseline.

**Effect decoding is additive and does not move these buckets.** The overlay
buckets are settled before the effect pass, so rows that gained a value from an
effect are still counted under `Not in table`; merging them into `Decoded OK`
would double-count and move the baseline for unrelated reasons. `Effect blobs`
is reported separately -- without it, 61,617 rows gain a value yet the summary
prints identically.

Physical value coverage -- `fields.parquet` rows with a non-null `value_*` --
is a different population from the overlay's input rows: the reference
export has 966,560 typed rows out of 1,299,168 (74.40%), measured from its
columns, and it is not a fraction of all game information understood.
`Typed`, the overlay counter, the `compatible_checksum` buckets that separate
"nobody described this" from "we missed this", and
`tools/summarize_value_coverage.py` for your own exports are in
[`docs/USAGE.md`](docs/USAGE.md#fieldsparquet). Decode errors are checked
separately by `tools/check_decode_errors_corpus.py`, because `vrfkit validate`
prints no overlay counters.

## Supported builds and the cost of a new build

The payload transform changes per game build, but far more is **constant**
across the 29 registered releases 11.06 through 13.11 (including
china-13.11): the PRNG and its multipliers, the seed-mix skeleton, the
64 -> 32 -> 8 -> tail staging, the tail-XOR handling, and even the S-box table
itself. Each build supplies its own `word64` / `word32` / `byte` operation
sequence (order, rotations, complements, and whether the S-box stage is used)
plus three constants: `SEED_ADDEND`, a signed `INIT_A_OFFSET`, and the S-box
flag. They are the `transforms!` entries in
`crates/vrf-transform/src/lib.rs`, the single source of truth.

In all twenty-nine registered builds the **tail-XOR byte equals the low byte of the seed
addend.** It is a derived value, not an independent constant: `SeededTransform`
defaults `TAIL_XOR` to `SEED_ADDEND as u8`, and a build that broke the pattern
would fail its 1- and 7-bit vectors, which `vectors_cover_the_staging_boundaries`
in `crates/vrf-transform/tests/golden.rs` requires for every registered build.
So adding a build is one `transforms!` line: its branch, `SEED_ADDEND`, signed
`INIT_A_OFFSET` and the step list; everything else is shared.

Every registered build has been tried on a live replay. A machine-local corpus
can rotate; the reproducible oracle is
88 mechanically extracted golden vectors (11 staging boundaries per
build, eight builds) plus 1,422 native-machine-code vectors: 1,264 for the
sixteen recovered 11.06--12.09 builds, with a full 48-sample main/checkpoint
validation ([build support validation report](docs/LEGACY_BUILD_SUPPORT.md)),
and 79 each for 13.08 and 13.09. The 13.10 transform has eleven fixed boundary
vectors, five checked against its native reader, plus a full-replay block oracle;
the 13.10 array layout has a pinned replay payload regression. The 768-byte
S-box is shared across builds, which makes it usable as a **signature for
locating the transform function in a binary.**

## Design

**Parallel across replays, sequential within one.** The content-block header and
declared bit-length are plaintext, and only the payload transform is a pure
function of `(bits, seed)`. Decode is not: it reads the GUID cache and channel
state earlier blocks mutate, and a stale group sets the wrong handle width, so a
replay decodes in order and parallelism is per replay
([why](docs/PERFORMANCE_NOTES.md#decode-stays-sequential-within-a-replay)).

**Output is Parquet.** Columnar storage collapses the repeated path and name
strings via dictionary encoding, zstd compresses it well, and it reads directly
in `pyarrow` / `polars` / `pandas` / `duckdb`. NDJSON is reader-bound: on a
1.8-million-row movement stream, JSON parsing was measured at 84% of processing
time.

## Generated files

Three files are generated and must never be edited by hand; their targets,
generators and regeneration steps are in
[`CONTRIBUTING.md`](CONTRIBUTING.md#generated-files--never-hand-edit). The
S-box and golden vectors are extracted tables whose integrity
`extracted_tables_are_intact` (`crates/vrf-transform/tests/golden.rs`) checks.
The overlay table (`crates/vrf-decode/src/table.rs`) and
`tools/equippable_table.py` are maintained in the repository, not generated.

## Provenance

vrfkit is derived from [ValorantReplayParser](https://github.com/michel-giehl/ValorantReplayParser)
(MIT), with the original reference at
[`2e4d3ad`](https://github.com/michel-giehl/ValorantReplayParser/commit/2e4d3aded2e892cda21e0a66c4b55c73b3b7a07f)
(2026-09-30). Later upstream changes are inventoried in dated audits, kept in
[`docs/archive/`](docs/archive/):

| Upstream through | Audit |
|---|---|
| [`09a8e1e`](https://github.com/michel-giehl/ValorantReplayParser/commit/09a8e1e1d81c48840b8810f523f1595e539b7d55) (2026-10-27) | [`docs/archive/UPSTREAM_AUDIT_2026_10.md`](docs/archive/UPSTREAM_AUDIT_2026_10.md) |
| [`400f729`](https://github.com/michel-giehl/ValorantReplayParser/commit/400f7295964a7f6486378eac6decda3cefe42acb) (2026-11-07) | [`docs/archive/UPSTREAM_AUDIT_2026_11.md`](docs/archive/UPSTREAM_AUDIT_2026_11.md) |
| [`fbf24b6`](https://github.com/michel-giehl/ValorantReplayParser/commit/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8) (2026-11-11) | [`docs/archive/UPSTREAM_AUDIT_2026_11_16.md`](docs/archive/UPSTREAM_AUDIT_2026_11_16.md) |
| [`3e46cfa`](https://github.com/michel-giehl/ValorantReplayParser/commit/3e46cfa12c4bb811c1517c462293e08c3e07c186) (through 2026-12-13) | [`docs/archive/UPSTREAM_AUDIT_2026_12.md`](docs/archive/UPSTREAM_AUDIT_2026_12.md) |

The [13.11 integration](docs/BUILD_VERIFICATION.md#1311-integration-run)
covers the global transform and five published test cases through `3e46cfa`,
and [China 13.11 support](docs/BUILD_VERIFICATION.md#china-1311) covers the
China 13.11 transform and six published test cases through
[`c125de3`](https://github.com/michel-giehl/ValorantReplayParser/commit/c125de3).
See [`NOTICE.md`](NOTICE.md) for attribution.

## License

Apache License 2.0; see [`LICENSE`](LICENSE). Releases up to and including
v0.2.0 were published under the MIT License. Third-party notices are in
[`NOTICE.md`](NOTICE.md).

This is an independent, community-developed tool. It is not affiliated with,
endorsed by, sponsored by, or approved by Riot Games. VALORANT, Riot Games,
and all related trademarks are the property of Riot Games, Inc.
