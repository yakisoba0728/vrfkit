# Command guide

Start in a checkout with Rust 1.86.0. These commands use an authorized local
input named `match.vrf`. Keep inputs unchanged and choose fresh destinations
in a private working directory. Avoid posting raw terminal output.

```sh
cargo +1.86.0 install --locked --path crates/vrfkit
vrfkit --version
vrfkit inspect --json --redact-identifiers -- match.vrf
vrfkit validate --redact-identifiers -- match.vrf
vrfkit gameplay --json -- match.vrf > gameplay.json
```

Check each exit status. A shell redirection can create an empty file even
when the command fails. For a finished report, start with [gameplay](#gameplay).
To see events before the read finishes, use [Rust or Python streaming](RUST_API.md#subscribe-to-gameplay).
For tables and tools, jump to [export](#export) or [Python commands](#python-commands).

## Native CLI

The six commands below are the default binary. A build with
`--no-default-features` retains `inspect`, `validate`, `diag` and `gameplay`.
Use `vrfkit --help`, `-h`, `--version` or `-V`, including after a subcommand.
Supply one UTF-8 input path. Options may surround it, each at most once.
Use `--key=value` or `--key value` for options taking a value. A standalone
`--` ends option parsing, even when the filename begins with a dash.

### inspect

```sh
vrfkit inspect --redact-identifiers -- match.vrf
vrfkit inspect --redact-identifiers --json -- match.vrf > header.json
```

Read replay information, header, version branch and chunk inventory without
decoding gameplay. Text is the default. `--json` emits a document to stdout.
Redaction hides the friendly name, timestamp and session identifier. Build
and protocol information remains useful for [patch analysis](PATCH_ONBOARDING.md).
Treat unredacted inspection as private.

### validate

```sh
vrfkit validate --redact-identifiers -- match.vrf
```

Check main ReplayData content framing. The command counts and skips
checkpoints. `--diagnostics` provides private malformed or skipped event
context and conflicts with `--redact-identifiers`. The latter suppresses
paths, branch and detailed event text.

With classified RepLayout or ClassNetCache content, malformed packets,
unfinished partial chains, resource or bunch failures, unopened channels,
unread content after package-map exports, lost blocks and ReplayData
trailing bytes affect the verdict. Rejections before framing can still
appear in the evidence. A pass covers the framing predicate only. Check
unknowns and decoding errors separately. An empty classified population
takes precedence and returns 2. See [exit codes](#exit-codes).

### diag

```sh
vrfkit diag --redact-identifiers -- match.vrf
vrfkit diag --redact-identifiers --json diagnostic.json -- match.vrf
```

Walk the main stream **and all checkpoints**. Emit bounded JSON counters
by failure kind and cause, group, function count and handle. There are no
Parquet tables. Here `--json` takes an output path. Without it, JSON goes
to stdout. `--include-payloads` retains bounded raw samples and conflicts
with `--redact-identifiers`. Use redaction to suppress paths, branch and
raw samples.

### gameplay

```sh
vrfkit gameplay -- match.vrf
vrfkit gameplay --json -- match.vrf > gameplay.json
```

Text gives a quick summary. JSON v1 supplies replay-local player references,
played rounds, unplayed awards, spike custody, native deaths, kill evidence
and reward updates from the main stream. Names and account identifiers are
omitted. The build and timing remain. Treat an apparently anonymous
sequence as potentially recognizable.

1. Check `schema_version`, `replay_build` and `coverage.block_verdict`.
2. Read `coverage.partial_rows`, `decode_errors`, `unknown_events` and
   `skipped_checkpoints` alongside the result.
3. Compare `kill_data_supported` and `kill_data_parents` before reasoning
   about `counts.matched`. Unsupported, supported with no observations and
   observed with no match are different outcomes.
4. Use played rounds for round rates. Keep `awarded` separate. Preserve
   unknown carriers and unmatched deaths. The CLI never opts into
   [world doors](RUST_API.md#world-doors).

### vrfview

```sh
vrfkit vrfview --out viewer.json -- match.vrf
vrfkit vrfview --sample-hz 0 --out distinct.json -- match.vrf
vrfkit vrfview --sample-hz 12 --gzip --out viewer.json.gz -- match.vrf
```

Produce a redacted vrfview v1 timeline for a 2D viewer. The default is
12 Hz. Use integer rates 1 through 1000 Hz or 0 to keep every distinct
timestamp. Duplicate timestamps can still collapse at 0. Movement is
sampled separately for each player. Preserve resets and forced samples
when comparing tracks.

Plain output is UTF-8 JSON ending in LF. Only `--gzip` chooses compression,
regardless of suffix. The reproducible gzip stream encloses the same JSON
and LF. Gzip to a terminal is refused. Without `--out` the destination is
stdout. With it, output is staged and published as a new file. `--force`
requires `--out` and permits replacement of a regular file. Replays and
symbolic links are protected.

### export

```sh
vrfkit export --out main -- match.vrf
vrfkit export --out saved --checkpoints --low-resource --progress --cancel-file stop.flag -- match.vrf
```

`--out DIR` is required. Native export uses Arrow schemas, bounded Parquet
writers with Zstandard compression and a `manifest.json` containing schema,
producer and coverage evidence. **Exports can contain identifiers and raw
payloads.** Use them only in an authorized local environment.

| Scope | Parquet table stems |
| --- | --- |
| Main | `fields`, `movement`, `actors`, `net_guids`, `events`, `partials` |
| With `--checkpoints` | `checkpoint_fields`, `checkpoint_actors`, `checkpoint_net_guids`, `checkpoint_blocks`, `checkpoint_guid_entries`, `checkpoint_export_groups`, `checkpoint_export_fields` |

Each stem ends in `.parquet` on disk. Enabling checkpoints keeps the first
five main tables unchanged. Any checkpoint rejections follow the main
`partials` rows. Treat each snapshot as a separate population even when
numeric actor or field references coincide.

Use `--low-resource` for serial work, `--progress` for stderr progress and
`--cancel-file PATH` to stop before publication when that file appears.
The destination may be new, empty or contain only recognized export
output. Foreign entries, links, aliases and redirected destinations are
refused. Publication follows writer close, cancellation and destination
checks. Check the process status before consuming a manifest.

## Python commands

The `vrfkit-tools` distribution imports as `vrfkit_tools`. It is separate
from the native [`vrfkit-py` SDK](RUST_API.md#python-sdk). Use Python 3.11+
in a virtual environment. Run the first command directly from a checkout.
For a console script install `.` or install the Parquet extra once for
columnar readers, extraction, conversion and bridge checks.

```sh
python3 -B -S -m vrfkit_tools --help
python -m pip install ".[parquet]"
vrfkit-tools --help
```

Substitute `python -m vrfkit_tools` for `vrfkit-tools` throughout. Append
`--help` to a route to see accepted values. Source maintenance commands
use the checkout. Optional Arrow and NumPy imports occur when needed.
Inputs are local files or report directories. Never pass an untrusted
path as a native executable or bridge tools directory.

### Analytics

```sh
vrfkit-tools aggregate --gameplay-json gameplay.json --role attack --metrics win,plant --output pooled.json
vrfkit-tools tactical --gameplay-json gameplay.json --format both --output tactics
vrfkit-tools card gameplay.json --format html --lang ko --output card.html
vrfkit-tools export-formats --gameplay-json gameplay.json --format sqlite --output rounds.sqlite
vrfkit-tools diff gameplay.json candidate.json --kind gameplay --format json
vrfkit-tools map viewer.json --bin-cm 200 --top-k 5 --format both --output locations
vrfkit-tools session --gameplay-json gameplay.json --lang en --csv --ndjson --output session
```

| Route | What to supply and how to interpret it |
| --- | --- |
| `aggregate` | Repeat `--gameplay-json FILE` or `--match-report DIR` within one source kind. Pool eligible evidence by exact build and role. Use `--team 1=Blue` and one assignment per input to select a perspective. Choose `--role attack`, `defense` or `both`. `--format compare` requires a single role. `--metrics` selects compatible keys among `win`, `plant`, `post_plant`, `retake` and `half`. Identical evidence collapses by default. `--duplicates error` rejects duplicates. Use a new `--output` file. |
| `tactical` | Combine repeated source flags in input order. `--output` is required. Choose `json`, `markdown` or `both`. The last writes `.json` and `.md`. Read each denominator and withheld count before comparing rates. |
| `card` | Supply one gameplay file, report directory or `-` for standard input, either positionally or via `--input`. Choose `--lang en` or `ko` and `--format markdown`, `html`, `ansi` or `json`. Omit `--output` for stdout. |
| `export-formats` | Choose one source kind as for `aggregate`. Use `--format csv` or `ndjson` for a directory, or `sqlite` for a database. Equivalent tables cover matches, rounds, players, kills, assists, trades, economy and plants. SQLite adds `v_player_kda`, `v_site_outcomes` and `v_round_summary`. |
| `diff` | Give baseline and candidate paths. Choose `--kind gameplay`, `vrfview` or `match-report`, or use detection. `--pos-tol-cm` and `--time-tol-ms` default to zero. Use `text`, `markdown` or `json` and optionally `--output`. A difference returns 1. |
| `map` | Give spatial inputs for one level. `--map` declares a common level for unnamed inputs. Select `--side attack` or `defense` and `--round-phase buy`, `live`, `post`, `pre-plant` or `post-plant`. Bins use centimeters. `--format both` writes JSON and SVG to an output stem. |
| `session` | Choose positional inputs or repeated source flags. `--baseline`, `--economy` and `--map` supply context. `--lang en` or `ko`, `--csv` and `--ndjson` control a fresh `--output` directory with cards, comparisons, tables and a manifest. |

For example, two witnessed successful retakes out of three eligible attempts
yield 2/3. A fourth round with an unresolved plant must be reported as
unresolved. It cannot turn that rate into 2/4. With no eligible attempts,
withhold the rate. Use `aggregate` within its bounds of 4,096 inputs, 64 MiB
per document, 16 MiB per record and 8 GiB total input.

### Extraction, conversion and batch work

Use a complete export directory for these operations. Inspect the view
selector and destination options in the installed version before choosing
a bridge output. A bridge directory, a single JSON file and a Parquet
table have different contracts.

```sh
vrfkit-tools extract --help
vrfkit-tools match-report --help
vrfkit-tools jsonl main --table events --out events.jsonl
vrfkit-tools valplay --help
vrfkit-tools export-replays --exe target/release/vrfkit --corpus inputs --out batch --checkpoints
```

| Route | Use |
| --- | --- |
| `extract` | Select a named structured view of exported evidence. Examples include rounds, combat, the kill ledger, economy, ability statistics, round participants and round rewards. Check the view's [input and output contract](REVIEW_V1.md#bridge-adapters) before interpreting an empty result. |
| `match-report` | Build a report directory with joined evidence and a receipt. Keep the complete directory intact for `--match-report DIR` consumers. Main and checkpoint witnesses retain their original scopes. |
| `jsonl` | Convert an export table to reversible JSON Lines. The first object describes `vrfkit.parquet-jsonl` version 1, table, columns and row count. Each following object holds a row in `values`. Binary fields use hex. Keep schema, nulls and row order. These files are private. |
| `valplay` | Convert the local export into a Valplay bundle. Treat packet, payload and shot evidence as sensitive. Keep the result distinct from native vrfview v1 JSON. |
| `export-replays` | Supply `--exe`, a top-level `--corpus` directory and separate `--out` root. Build the executable first with `cargo +1.86.0 build --locked --release -p vrfkit`. `--checkpoints` and `--low-resource` forward native options. The batch verifies receipts before reusing unchanged results. `--watch SECONDS` rescans at intervals of at least five seconds. Interrupt to cancel. |

The corresponding Python entry points are `vrfkit_tools.extract.write_view`,
`extract.match_report`, `convert.export_jsonl`, `convert.valplay_bundle`
and `ops.export_replays` under the same package. Use explicit keyword
destinations and preserve receipts when moving results.

### Review, patch and mode

```sh
vrfkit-tools review viewer.json --profile AUTO --round-trip
vrfkit-tools review enriched.json --profile V1_20_BRIDGE --require-review
vrfkit-tools review enriched.json --inspect
vrfkit-tools review saved --check-exports main --tools tools --round-trip
vrfkit-tools patch onboard --baseline before.json --target after.json --out proposal.json
vrfkit-tools patch drift before.json after.json --jobs 2 --format both --out drift
vrfkit-tools mode inspect saved --expect Bomb --require-checkpoints
vrfkit-tools mode verify dossier.json
```

- `review` validates the core and declared review families. `--profile`
  accepts `AUTO`, `V1_16` or `V1_20_BRIDGE`. `--inspect` quarantines damaged
  families. `--gameplay-text` projects supported text. Use `--core FILE` with
  `--main-only FILE` for producer controls or `--check-exports DIR` with a
  checkpoint-enriched export as the positional input. The latter needs
  the pinned bridge and trusted adapters. See [Review v1](REVIEW_V1.md).
- `patch onboard` compares explicit evidence snapshots, export directories
  or replays. `patch drift` groups inputs by branch, with `--jobs` from
  1 to 4, optional `--progress` and `--require-historical`. For replay
  inputs set `--vrfkit EXE`. Choose `--format json`, `markdown` or `both`.
  The last needs `--out STEM` and writes `STEM.json` and `STEM.md`.
- `mode inspect` examines an export. `--expect` accepts `Bomb` or
  `Swiftplay`. `mode verify` checks a separate evidence dossier including
  discovery, holdout and control traces. A successful proposal remains
  disabled. See [patch and mode intake](PATCH_ONBOARDING.md).

### Maintenance and delivery

Use these commands from a checkout. Regeneration writes tracked outputs.
Review the changes and refresh adapters last after edits to package sources
or the route snapshot.

```sh
python3 -B -S -m vrfkit_tools docs check
python3 -B -S -m vrfkit_tools docs build --out build/manual
python3 -B -S -m vrfkit_tools notices check --trees
python3 -B -S -m vrfkit_tools audit ascii
python3 -B -S -m vrfkit_tools audit privacy
python3 -B -S -m vrfkit_tools audit graph
python3 -B -S -m vrfkit_tools audit licenses
python3 -B -S -m vrfkit_tools audit shims --check
```

| Route | Contract |
| --- | --- |
| `docs check` | Check the Markdown inventory, internal links and anchors, privacy, code fences and reviewed notices offline. `--integrated` also requires the complete tool routes, adapters, catalog, C header and Python stubs, then [checks examples with native tools](../CONTRIBUTING.md#verification). |
| `docs build` | Run the same checks, optionally with `--integrated`, and stage a portable Markdown copy in a new `--out DIR`. Default `build/docs`. |
| `notices check` | Check review pins, lock identities, recorded target graphs and `NOTICE.md`. Add `--trees` for a locked Cargo comparison or `--artifact PATH` for packaged documents. |
| `notices generate` | Refresh the recorded target graphs and root notice after review. `--bundle DIR` instead copies the current verified `LICENSE` and `NOTICE.md` into a new directory. See the [review ledger](../dev/licenses/README.md). |
| `audit` | `ascii` checks Rust text. `privacy` scans indexed paths and content. `graph` audits crate edges, targets and the C boundary. `licenses` checks the five workspace resolutions, immutable inputs and native attribution. `shims --write` regenerates 24 adapters and `shims --check` detects drift. |
| `smoke cli` | Use `--exe EXE` to check a built CLI. |
| `smoke public` | Use `--exe EXE` for the digest-pinned public fixture. `--all-builds` adds the other public cases, `--interop` checks columnar and review consumers, `--ci-output` supplies the native viewer hash to CI. This command downloads public test input. |
| `smoke corpus` | Provide `--exe EXE --corpus INPUTS --work-dir SCRATCH --output REPORT`. Repeat `--corpus` if needed. Set `--jobs` and `--executor thread` or `process`. Keep generated evidence and reports private. |

### Release packages

```sh
vrfkit-tools release version
vrfkit-tools release create --tag "$TAG" --commit "$COMMIT" --exe "$EXE" --directory dist/windows
vrfkit-tools release verify --tag "$TAG" --commit "$COMMIT" --directory dist/windows --expected-sha256 "$DIGEST"
```

`release version` prints the workspace version. For creation set `TAG` to a
matching v-prefixed version, `COMMIT` to the full lowercase Git revision
and `EXE` to the built image. Use a fresh directory. `release create`
produces a deterministic Windows x64 MSVC ZIP and SHA-256 sidecar by default.
The ZIP contains only `vrfkit.exe`, `LICENSE`, `NOTICE.md` and `build-info.json`.
For Linux use `--target x86_64-unknown-linux-gnu` and `--format tar.gz` or
`zip` on both operations.

Give `release verify` the producer digest from a trusted channel. Verify
before extraction. On the matching host, `--smoke` runs the verified binary.
`--public` or `--replay FILE` selects a public smoke input. Creating or
verifying an archive does not publish it.

## Exit codes

| Program | Status | Meaning |
| --- | --- | --- |
| Native CLI | 0 | Command succeeded. For `validate` the classified content passed. |
| Native CLI | 1 | Command, option, input or output error, or a counted validation failure. |
| Native CLI | 2 | `validate` found no classified content blocks, or the process could not read an argument as UTF-8. |
| Python tools | 0 | Success. Inspect warning lists, held proposals and coverage separately. |
| Python tools | 1 | Failed check or refusal. `diff` found a change. A batch failed or had no top-level inputs. |
| Python tools | 2 | Invalid arguments or input. `diff` maps invalid comparisons here. |
| Python tools | 3 | Conflicting evidence, including `aggregate` input or duplicate conflicts. |
| Python tools | 4 | Local I/O failure or a resource limit, including `aggregate` limits. |
| `export-replays` | 130 | Interrupted or cancelled batch. |

A failed comparison, an unavailable observation and a measured zero carry
different meanings. Record the status and the coverage together.
