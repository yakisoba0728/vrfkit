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
| Browse the guides by task | [`docs/README.md`](docs/README.md) |
| Build from source, pin a revision, run a first Rust or Python recipe | [`docs/ADOPTION.md`](docs/ADOPTION.md) |
| Run the CLI and read every tool and output column | [`docs/USAGE.md`](docs/USAGE.md) |
| See what is extractable and whether it is typed | [`docs/DATA.md`](docs/DATA.md) |
| Check a shot, ability, life or effect against other replay streams | [`docs/REPLAY_EVIDENCE.md`](docs/REPLAY_EVIDENCE.md) |
| Use the Rust reader: callbacks, ownership, errors | [`docs/RUST_API.md`](docs/RUST_API.md) |
| Use the optional gameplay observations | [`docs/GAMEPLAY_API.md`](docs/GAMEPLAY_API.md) |
| See which optimizations were kept and rejected | [`docs/PERFORMANCE_NOTES.md`](docs/PERFORMANCE_NOTES.md) |
| Build, test and open a PR | [`CONTRIBUTING.md`](CONTRIBUTING.md) (agents: [`CLAUDE.md`](CLAUDE.md)) |

For compatibility changes, see the [changelog](CHANGELOG.md) and the
[Rust migration notes](docs/RUST_API.md#additions-after-090).

## Quick start

The current release is [**0.9.0**](https://github.com/yakisoba0728/vrfkit/releases/tag/v0.9.0).
Use the tagged Windows CLI for inspection, validation, diagnostics and export.
The [v0.10.0 changes](CHANGELOG.md#unreleased) are in development. Build
from source for `gameplay`, native `vrfview` conversion, indexed checkpoints
and tactical reports. Until the version bump both builds print `vrfkit 0.9.0`.
Check `--help` on the executable you will run and record its source commit.

**Opening a replay in [vrfview](https://github.com/yakisoba0728/vrfview)?**
Convert the replay first. Open the resulting v1 bundle in the viewer.
Raw recordings, gameplay summaries and Parquet directories are different
inputs. See the [conversion walkthrough](docs/ADOPTION.md#open-a-replay-in-vrfview).

### Download

Download both the Windows x64 ZIP and its `.zip.sha256` file from the
[release](https://github.com/yakisoba0728/vrfkit/releases/tag/v0.9.0).
In PowerShell, check the digest before extracting the CLI.

```powershell
$zip = "vrfkit-v0.9.0-windows-x64.zip"
$expected = ((Get-Content "$zip.sha256" -Raw) -split '\s+')[0]
if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) { throw "Checksum mismatch" }
Expand-Archive $zip -DestinationPath .\vrfkit
.\vrfkit\vrfkit.exe --version
```

The ZIP also contains `LICENSE`, `NOTICE.md` and `build-info.json` with the tag,
commit, target and executable hash. The Rust library and Python tools ship as
source. See [release maintenance](CONTRIBUTING.md#tagged-windows-releases).

### Build from source

```bash
git clone --branch main https://github.com/yakisoba0728/vrfkit.git
cd vrfkit
git rev-parse HEAD

# Install the pinned toolchain once if needed.
rustup toolchain install 1.86.0 --profile minimal
cargo +1.86.0 build --release -p vrfkit --locked

./target/release/vrfkit --help
./target/release/vrfkit inspect match.vrf --json --redact-identifiers
./target/release/vrfkit validate match.vrf --diagnostics
./target/release/vrfkit gameplay match.vrf --json > match.json
./target/release/vrfkit vrfview match.vrf --sample-hz 4 --gzip > viewer.json.gz
./target/release/vrfkit diag match.vrf --json diagnostics.json
./target/release/vrfkit export match.vrf --out match-export --checkpoints
```

On Windows PowerShell, use `.\target\release\vrfkit.exe`. A source build does
not add the binary to `PATH`. The workspace crates are not published to
crates.io: the [adoption guide](docs/ADOPTION.md) is the canonical place for an
exact source pin, dependency flags and a first projected Python read.

Replace `match.vrf` with a replay you can use. Keep it unchanged during the
read. Use a new directory for `--out` and write analysis files beside it.
A later export can replace the whole directory. Check the
[publication rules](docs/USAGE.md#if-an-export-is-interrupted) before reusing it.

| Command | What to check |
|---|---|
| [`inspect`](docs/USAGE.md#inspect) | Header, branch and chunk inventory. On `main`, redaction hides the friendly name, session GUID and timestamp. On `v0.9.0` it hides only the friendly name. |
| [`validate`](docs/USAGE.md#validate) | ReplayData framing. Exit 0 means the scored blocks passed, 1 indicates failure and 2 indicates no blocks to score. Checkpoints and value accuracy need separate checks. |
| [`gameplay`](docs/USAGE.md#gameplay) | Main-stream roster, rounds, spike custody, deaths and rewards. Check `coverage.block_verdict`, decode errors and support flags even on exit 0. JSON retains replay-local references and omits account IDs and player names. |
| [`vrfview`](docs/USAGE.md#vrfview) | Redacted main-stream v1 bundle. Check player tracks, sampling rate and layer coverage before interpreting gaps. |
| [`diag`](docs/USAGE.md#diag) | Main and checkpoint diagnostics. `--json` takes an output path here. Without it the command prints JSON to stdout. |
| [`export`](docs/USAGE.md#export) | Parquet tables and a manifest. Use `--checkpoints` for independent snapshots and `--low-resource` for serial processing. |

Keep replays, exports and diagnostics private. Redacting an inspection report
does not change other commands' output. Paths, account identifiers and raw
payloads can occur in those files.

### Rust applications

[`ReplayReader`](docs/RUST_API.md) lends record batches to callbacks.
`read_path` streams a seekable file, `read` borrows bytes, and `read_bounded`
buffers a finite stream through EOF under a byte cap. Callbacks are provisional
until the read succeeds. Enable checkpoints explicitly or use
[`CheckpointReader`](docs/RUST_API.md#direct-checkpoint-reads) to read one by index.

```bash
cargo +1.86.0 run --release -p vrfkit --no-default-features --locked --example stream_replay -- match.vrf
cargo +1.86.0 run --release -p vrfkit --no-default-features --locked --example gameplay_inputs -- match.vrf
```

The core build includes `inspect`, `validate`, `diag` and `gameplay` without
Arrow, Parquet or Zstd. The [adoption guide](docs/ADOPTION.md) covers an exact
source pin, stdin, checkpoints and body identity. The
[gameplay guide](docs/GAMEPLAY_API.md) shows how to read a match, follow
individual histories and keep unresolved identities visible.

## What vrfkit preserves

A framed RepLayout property carries a handle and a bit length. Even when the
replay lacks a name or type, the reader can keep the raw window. Where
available, `NetFieldExportGroup` declarations supply names and the type
overlay adds values. The reader also preserves unresolved RPCs.

Check the [limits](docs/ADOPTION.md#support-and-preservation-limits) before
using those rows. Framing can fail, a decoded movement RPC can yield samples
in place of a duplicate raw window, and synthesized children may have no
raw bytes of their own.

## Supported VALORANT builds

Each row names a registered branch, with the common `++Ares-Core+` prefix
omitted. Gaps such as 13.03 and 13.07 have no entry. The [recorded
audits](docs/BUILD_VERIFICATION.md) cover **1,063 distinct replays** across
several source revisions. A clean result includes validation, checkpoint
export and independent comparisons of the observed evidence fields.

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

The [13.08 exception](docs/BUILD_VERIFICATION.md#1308) was a case-only
checkpoint path difference. A [separate 13.11
comparison](docs/BUILD_VERIFICATION.md#1311-integration-run) exported 49 more
replays. Two had similar differences. The current verifier counts
[corroborated aliases](docs/CHECKPOINT_PATH_RESOLUTION.md#cross-check-against-the-main-stream)
separately. Use `--strict-guid-case` to require exact spellings.

### Structured values

The exporter has [18 measured routes](docs/DATA.md#structured-array-children).
All 18 are enabled on registered builds from 13.01 through 13.06 and from
13.09 through 13.11, including China 13.11. The 13.08 reader excludes
projectile paths. Earlier builds enable [smaller sets](docs/LEGACY_BUILD_SUPPORT.md#measured-array-routes).
A route also requires the matching layout in the input. For instance, an
`ActiveBlinds` parent without children can be an empty delta or an
unexpanded array. Check [blind coverage](docs/BLINDS.md) before counting
observations.

The Rust reader separately offers [56 opt-in wire routes](docs/RUST_API.md#declaration-checked-wire-values)
through `ReadOptions::with_wire_routes` or `with_wire_values(true)`. Iterate
`Route::all()` for the current set. Deprecated `Route::ALL` retains 31. These
observations accompany field rows and have their own counters.

## Output

The main export writes six Parquet tables and `manifest.json`.
`--checkpoints` adds seven tables. See the [schemas and join rules](docs/USAGE.md#3-output)
and the [data catalogue](docs/DATA.md).

### Analyze a match

For [tactical reports](docs/USAGE.md#tactical-engagements-and-match-reports),
run `match_report.py` on an export. It includes the engagement evidence,
team and player totals, opening kills, trade windows and retake denominators.
Use `confirmed_teams` and `confirmed_played_rounds` when comparing completed
results. The v1 `played_rounds` field counts starts, including awards and
unknown outcomes.
Use [`extract_round_participants.py`](docs/DATA.md#round-participation-evidence)
to inspect penalty lists and [`extract_respawn_counts.py`](docs/LIVES.md#compare-the-character-counter-at-a-checkpoint)
to compare checkpoint counters with reset calls. The
[analysis helpers](docs/USAGE.md#analysis-helpers) cover economy, damage,
abilities, movement, status effects and spike custody.

### JSONL for Python and other consumers

Use Python 3.11 or newer in an isolated environment.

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

**Test suites.** On 64-bit targets, a local
`cargo +1.86.0 test --workspace --locked` run passed
**2314 Rust tests (Linux)** with zero failures or ignored tests. Platform
gates select **2295 Rust tests (Windows)** and **2308 Rust tests (other Unix)**.
The full Python suite has **6238 Python tests**. The
[documentation guard](tools/check_docs.py) measures the suites on the
current platform. Run [the example tests](CONTRIBUTING.md) separately.

Tagged Windows releases run CI, check the packaged CLI on a public replay
and publish that same ZIP. See [CI](CONTRIBUTING.md#what-ci-runs),
[release maintenance](CONTRIBUTING.md#tagged-windows-releases) and the
[validation suite](docs/USAGE.md#6-validation-suite) for coverage and limits.

Use `tools/bench_export.py` for wall time and the [resource harness](docs/RESOURCE_BENCHMARKS.md)
for paired CPU, memory and exact-output comparisons. [Performance notes](docs/PERFORMANCE_NOTES.md)
record the measured changes and rejected experiments. The [C# comparison](docs/REFERENCE_COMPARISON.md)
checks shared observations. Work differs between the two parsers.

## The Event chunk -- the server's own timeline

Native Event chunks give an independent comparison for RPC-derived
observations. On the 13.01 reference replay, all 132 `characterDeath`
killer/victim pairs matched `MulticastNotifyKilledEnemy` in order. None
matched in reverse. A separate layout check consumed 109,126 Event chunks
from 527 replays of 13.01, 13.02 and 13.04 with no residual bytes or
unknown groups.

The [seven known groups](crates/vrf-container/src/event.rs) use a tag,
group-specific words, an enum name and a time in seconds. The exporter
checks those fields, including agreement with `time1` within 1.001 ms.
On a mismatch, the derived columns remain null and `raw_payload` keeps
the original. [Event validation](docs/USAGE.md#eventsparquet) describes
the additional checks in the gameplay API.

## Whole-corpus robustness

A 100% score in `validate` covers the scored main blocks. The score
includes explicitly preserved payloads and excludes partial reassembly
rejections. For example, an unresolved ClassNetCache payload can become
one reserved row with handle `u32::MAX`. Its raw bits are available for
[further analysis](docs/RECOVERED_RPCS.md). Check the [loss counters](docs/USAGE.md#quality----the-completeness-accounting)
and [per-build evidence](docs/BUILD_VERIFICATION.md) separately.

## Type overlay

The `value_*` columns add an interpretation to a raw field window. An unknown
type or a failed value decode leaves the raw window available. Distinguish
these rows from synthesized children, zero-bit markers, whole preserved RPCs
and movement samples. See [field storage](docs/USAGE.md#fieldsparquet).

The [overlay table](crates/vrf-decode/src/table.rs) has 1,219 entries in
284 groups and 96 handle mappings. Resolution tries the group and its
alias, scoped declarations, four engine object-reference names and finally
a [checksum lookup](docs/CHECKSUM_TYPES.md). See [overlay resolution](docs/OVERLAY_RESOLUTION.md)
for the order within a group and the rules for conflicting names.

The [committed reference export](tools/baselines/export_02d4d478.json)
records these counters for a 13.01 replay.

```
Decoded OK:   843,283      Decode errors:      0
Raw/Skip:      22,409      Not in table: 122,054
No field name:  1,249      Typed:          85.3%
Effect blobs:  61,617
```

The five buckets sum to 988,995 properties and RPC parameters offered
to the overlay. `Typed` divides `Decoded OK` by that total. The later
effect pass keeps its own count, so adding `Effect blobs` to the numerator
would change the meaning of the ratio.

To measure the share of physical rows with a non-null `value_*`, use
`tools/summarize_value_coverage.py`. This includes a different mix of rows,
such as expanded children. For decode errors use
`tools/check_decode_errors_corpus.py`. The `validate` command checks
framing without running the value overlay.

## Supported builds and the cost of a new build

Each supported branch has an exact entry in the
[transform registry](crates/vrf-transform/src/lib.rs). An unregistered region
or build cannot borrow a neighboring entry. Adding support also requires
boundary vectors, layout decisions, per-route checks, corpus baselines and
[replay evidence](CONTRIBUTING.md#replay-evidence-for-parser-changes).
See [arithmetic evidence](docs/BUILD_VERIFICATION.md#arithmetic-evidence) for
the vector sets and [array admission](docs/LEGACY_BUILD_SUPPORT.md#measured-array-routes)
for what remains disabled when a sample lacks a route.

## Design

Within each pass, decoding depends on earlier changes to the GUID cache
and channel state. Blocks therefore [decode in order](docs/PERFORMANCE_NOTES.md#decode-stays-sequential-within-a-replay).
The default exporter can overlap decompression, table writing and the
independent checkpoint pass. `--low-resource` runs them serially.

The Parquet writers choose dictionary encoding per column and use Zstd by
default. See [writer measurements](docs/PERFORMANCE_NOTES.md#dictionary-encoding-is-chosen-per-column)
for the workloads behind these choices.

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
(2026-09-30). The [reference comparison](docs/REFERENCE_COMPARISON.md#upstream-revisions)
records the later revisions and their evidence, including
[global](docs/BUILD_VERIFICATION.md#1311-integration-run) and
[China 13.11](docs/BUILD_VERIFICATION.md#china-1311).
See [`NOTICE.md`](NOTICE.md) for attribution.

## License

Apache License 2.0; see [`LICENSE`](LICENSE). Releases up to and including
v0.2.0 were published under the MIT License. Third-party notices are in
[`NOTICE.md`](NOTICE.md).

This is an independent, community-developed tool. It is not affiliated with,
endorsed by, sponsored by, or approved by Riot Games. VALORANT, Riot Games,
and all related trademarks are the property of Riot Games, Inc.
